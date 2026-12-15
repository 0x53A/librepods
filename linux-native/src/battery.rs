//! Optional standard BlueZ battery provider. No experimental flag or bus policy
//! is changed; unsupported/denied registration is reported independently.
use crate::{control::Shared, settings::DeviceState};
use anyhow::Result;
use std::{sync::Arc, time::Duration};
use tokio::sync::watch;
use zbus::{OwnedObjectPath, fdo::ObjectManager, names::OwnedUniqueName};
pub const ROOT: &str = "/org/librepods/battery";
pub const OBJECT: &str = "/org/librepods/battery/headset";
const MANAGER: &str = "org.bluez.BatteryProviderManager1";
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    pub device: String,
    pub percentage: u8,
}
/// Never publish case charge as headset charge. Zero is a real empty battery;
/// sentinel/absent values remain unknown instead of turning into percentages.
pub fn percentage(state: &DeviceState) -> Option<u8> {
    ["left", "right"]
        .into_iter()
        .filter_map(|k| state.batteries.get(k))
        .filter_map(|b| b.percent)
        .min()
        .or_else(|| state.batteries.get("headphone").and_then(|b| b.percent))
}
struct Provider {
    percentage: u8,
    device: OwnedObjectPath,
}
#[zbus::interface(name = "org.bluez.BatteryProvider1")]
impl Provider {
    #[zbus(property)]
    fn percentage(&self) -> u8 {
        self.percentage
    }
    #[zbus(property)]
    fn device(&self) -> OwnedObjectPath {
        self.device.clone()
    }
    #[zbus(property)]
    fn source(&self) -> &str {
        "LibrePods"
    }
}
pub struct Reporter {
    connection: zbus::Connection,
    owner: OwnedUniqueName,
    adapter: String,
    device: String,
}
impl Reporter {
    /// Injectable connection for private-bus tests. Production uses system().
    pub async fn register_on(
        connection: zbus::Connection,
        observation: &Observation,
    ) -> Result<Self> {
        let device = OwnedObjectPath::try_from(observation.device.clone())?;
        let (adapter, leaf) = observation
            .device
            .rsplit_once('/')
            .ok_or_else(|| anyhow::anyhow!("invalid BlueZ device path"))?;
        anyhow::ensure!(
            adapter.starts_with("/org/bluez/hci")
                && leaf.starts_with("dev_")
                && observation.percentage <= 100,
            "invalid battery target"
        );
        let owner = zbus::fdo::DBusProxy::new(&connection)
            .await?
            .get_name_owner(zbus::names::BusName::try_from("org.bluez")?)
            .await?;
        connection.object_server().at(ROOT, ObjectManager).await?;
        connection
            .call_method(
                Some(owner.as_str()),
                adapter,
                Some(MANAGER),
                "RegisterBatteryProvider",
                &(OwnedObjectPath::try_from(ROOT)?,),
            )
            .await?;
        connection
            .object_server()
            .at(
                OBJECT,
                Provider {
                    device,
                    percentage: observation.percentage,
                },
            )
            .await?;
        Ok(Self {
            connection,
            owner,
            adapter: adapter.into(),
            device: observation.device.clone(),
        })
    }
    pub async fn update(&self, percentage: u8) -> Result<()> {
        anyhow::ensure!(percentage <= 100, "invalid battery percentage");
        let owner = zbus::fdo::DBusProxy::new(&self.connection)
            .await?
            .get_name_owner(zbus::names::BusName::try_from("org.bluez")?)
            .await?;
        anyhow::ensure!(
            owner == self.owner,
            "BlueZ restarted; battery provider must register again"
        );
        let iface = self
            .connection
            .object_server()
            .interface::<_, Provider>(OBJECT)
            .await?;
        let mut provider = iface.get_mut().await;
        if provider.percentage != percentage {
            provider.percentage = percentage;
            provider.percentage_changed(iface.signal_emitter()).await?;
        }
        Ok(())
    }
    pub async fn close(self) {
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            self.connection.call_method(
                Some(self.owner.as_str()),
                self.adapter.as_str(),
                Some(MANAGER),
                "UnregisterBatteryProvider",
                &(OwnedObjectPath::try_from(ROOT).unwrap(),),
            ),
        )
        .await;
        // Drop the owning connection as the final cleanup even if BlueZ vanished.
    }
}
pub async fn run(mut rx: watch::Receiver<Option<Observation>>, shared: Arc<Shared>) {
    let mut reporter: Option<Reporter> = None;
    let mut retry = tokio::time::Instant::now();
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {r=rx.changed()=>{if r.is_err(){break;}},_=tick.tick()=>{}}
        let target = rx.borrow_and_update().clone();
        if reporter
            .as_ref()
            .is_some_and(|r| target.as_ref().is_none_or(|t| t.device != r.device))
        {
            if let Some(r) = reporter.take() {
                r.close().await;
            }
            retry = tokio::time::Instant::now();
        }
        let Some(target) = target else {
            shared
                .status
                .write()
                .unwrap_or_else(|p| p.into_inner())
                .battery_provider_error
                .clear();
            continue;
        };
        let result = if let Some(r) = &reporter {
            tokio::time::timeout(Duration::from_secs(2), r.update(target.percentage))
                .await
                .map_err(anyhow::Error::from)
                .and_then(|r| r)
        } else if tokio::time::Instant::now() >= retry {
            match tokio::time::timeout(Duration::from_secs(2), async {
                Reporter::register_on(zbus::Connection::system().await?, &target).await
            })
            .await
            {
                Ok(Ok(r)) => {
                    reporter = Some(r);
                    Ok(())
                }
                Ok(Err(e)) => Err(e),
                Err(e) => Err(e.into()),
            }
        } else {
            continue;
        };
        let error = if let Err(e) = result {
            if let Some(r) = reporter.take() {
                r.close().await;
            }
            retry = tokio::time::Instant::now() + Duration::from_secs(30);
            e.to_string()
        } else {
            String::new()
        };
        shared
            .status
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .battery_provider_error = error;
    }
    if let Some(r) = reporter {
        r.close().await;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn percentage_preserves_zero_and_excludes_case_and_unknown() {
        let mut s = DeviceState::default();
        for (k, p) in [("left", Some(0)), ("right", Some(80)), ("case", Some(99))] {
            s.batteries.insert(
                k.into(),
                crate::settings::Battery {
                    percent: p,
                    state: "discharging".into(),
                },
            );
        }
        assert_eq!(percentage(&s), Some(0));
        s.batteries.get_mut("left").unwrap().percent = None;
        assert_eq!(percentage(&s), Some(80));
        s.batteries.remove("right");
        assert_eq!(percentage(&s), None);
    }
}
