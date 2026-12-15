//! Session bus boundary. Device commands are bounded, connection-scoped requests.
use crate::settings::{Command, DeviceState};
use serde::{Deserialize, Serialize};
use std::{
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};
pub const BUS: &str = "org.librepods.Service1";
pub const PATH: &str = "/org/librepods/Service1";
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    pub device: String,
    /// Bluetooth control-plane state, independent of the microphone backend.
    pub connected: bool,
    pub state: String,
    pub enabled: bool,
    pub error: String,
    pub microphone_error: String,
    pub media_error: String,
    pub battery_provider_error: String,
    pub bluez_path: String,
    pub audio_packets: u64,
    pub decode_errors: u64,
    pub malformed_packets: u64,
    pub dropped_samples: u64,
    pub underruns: u64,
    pub headset: DeviceState,
}
pub struct Request {
    pub command: Command,
    pub deadline: tokio::time::Instant,
    pub reply: oneshot::Sender<Result<(), String>>,
}
#[derive(Default)]
pub struct Shared {
    pub enabled: Arc<AtomicBool>,
    pub shutdown: AtomicBool,
    pub recover_after_stop: bool,
    pub status: RwLock<Status>,
    pub packets: AtomicU64,
    pub decode_errors: AtomicU64,
    commands: RwLock<Option<mpsc::Sender<Request>>>,
    pub media: RwLock<Option<tokio::sync::watch::Sender<crate::media::Observation>>>,
    pub battery: RwLock<Option<tokio::sync::watch::Sender<Option<crate::battery::Observation>>>>,
}
impl Shared {
    pub fn with_recovery(recover_after_stop: bool) -> Self {
        Self {
            recover_after_stop,
            ..Default::default()
        }
    }
    pub fn publish_media(&self, s: &Status) {
        if let Some(tx) = self
            .media
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
        {
            let new = crate::media::Observation::from(&s.headset);
            tx.send_if_modified(|old| {
                if *old == new {
                    return false;
                }
                *old = new;
                true
            });
        }
    }
    pub fn publish_battery(&self, s: &Status) {
        if let Some(tx) = self
            .battery
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
        {
            let next = if s.connected {
                crate::battery::percentage(&s.headset).map(|percentage| {
                    crate::battery::Observation {
                        device: s.bluez_path.clone(),
                        percentage,
                    }
                })
            } else {
                None
            };
            tx.send_if_modified(|old| {
                if *old == next {
                    false
                } else {
                    *old = next;
                    true
                }
            });
        }
    }
    pub fn snapshot(&self) -> Status {
        let mut s = self
            .status
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        s.enabled = self.enabled.load(Ordering::Acquire);
        s.audio_packets = self.packets.load(Ordering::Relaxed);
        s.decode_errors = self.decode_errors.load(Ordering::Relaxed);
        s
    }
    pub fn update(&self, state: &str, error: &str) {
        let mut s = self.status.write().unwrap_or_else(|p| p.into_inner());
        s.state = state.into();
        s.error = error.into();
    }
    pub fn connect(self: &Arc<Self>) -> (SessionGuard, mpsc::Receiver<Request>) {
        let (tx, rx) = mpsc::channel(8);
        *self.commands.write().unwrap_or_else(|p| p.into_inner()) = Some(tx);
        let mut s = self.status.write().unwrap_or_else(|p| p.into_inner());
        s.connected = true;
        s.headset = DeviceState::default();
        s.error.clear();
        (SessionGuard(self.clone()), rx)
    }
    pub async fn request(&self, command: Command) -> Result<(), String> {
        let tx = self
            .commands
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .ok_or("AirPods are disconnected")?;
        let (reply, rx) = oneshot::channel();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
        tx.try_send(Request {
            command,
            deadline,
            reply,
        })
        .map_err(|e| format!("Device command unavailable: {e}"))?;
        tokio::time::timeout_at(deadline, rx)
            .await
            .map_err(|_| "Device command timed out; delivery is uncertain".to_string())?
            .map_err(|_| "Device disconnected before command completed".to_string())?
    }
}
/// Dropping a connection clears stale observed values and disconnects all clients.
pub struct SessionGuard(Arc<Shared>);
impl Drop for SessionGuard {
    fn drop(&mut self) {
        *self.0.commands.write().unwrap_or_else(|p| p.into_inner()) = None;
        let mut s = self.0.status.write().unwrap_or_else(|p| p.into_inner());
        if let Some(tx) = self
            .0
            .media
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
        {
            tx.send_replace(Default::default());
        }
        s.connected = false;
        self.0.publish_battery(&s);
        s.bluez_path.clear();
        s.headset = DeviceState::default();
        s.state = "disconnected".into();
        s.microphone_error.clear();
        s.dropped_samples = 0;
        s.underruns = 0;
    }
}
pub struct Control(pub Arc<Shared>);
#[zbus::interface(name = "org.librepods.Service1")]
impl Control {
    #[zbus(property)]
    fn api_version(&self) -> u32 {
        1
    }
    fn status(&self) -> String {
        serde_json::to_string(&self.0.snapshot()).expect("status serialization")
    }
    fn set_enabled(&self, enabled: bool) {
        self.0.enabled.store(enabled, Ordering::Release);
    }
    async fn set_setting(&self, name: &str, value: &str) -> zbus::fdo::Result<()> {
        let command = Command::setting(name, value)
            .map_err(|e| zbus::fdo::Error::InvalidArgs(e.to_string()))?;
        self.0
            .request(command)
            .await
            .map_err(zbus::fdo::Error::Failed)
    }
    async fn rename(&self, name: &str) -> zbus::fdo::Result<()> {
        let command =
            Command::rename(name).map_err(|e| zbus::fdo::Error::InvalidArgs(e.to_string()))?;
        self.0
            .request(command)
            .await
            .map_err(zbus::fdo::Error::Failed)
    }
    async fn refresh(&self) -> zbus::fdo::Result<()> {
        self.0
            .request(Command::Refresh)
            .await
            .map_err(zbus::fdo::Error::Failed)
    }
}
#[zbus::proxy(
    interface = "org.librepods.Service1",
    default_service = "org.librepods.Service1",
    default_path = "/org/librepods/Service1"
)]
pub trait Service {
    #[zbus(property)]
    fn api_version(&self) -> zbus::Result<u32>;
    fn status(&self) -> zbus::Result<String>;
    fn set_enabled(&self, enabled: bool) -> zbus::Result<()>;
    fn set_setting(&self, name: &str, value: &str) -> zbus::Result<()>;
    fn rename(&self, name: &str) -> zbus::Result<()>;
    fn refresh(&self) -> zbus::Result<()>;
}
pub async fn client_status() -> anyhow::Result<Status> {
    let bus = zbus::Connection::session().await?;
    let p = ServiceProxy::new(&bus).await?;
    Ok(serde_json::from_str(&p.status().await?)?)
}
pub async fn client_enable(enabled: bool) -> anyhow::Result<()> {
    let bus = zbus::Connection::session().await?;
    ServiceProxy::new(&bus).await?.set_enabled(enabled).await?;
    Ok(())
}
pub async fn client_setting(name: &str, value: &str) -> anyhow::Result<()> {
    let bus = zbus::Connection::session().await?;
    ServiceProxy::new(&bus)
        .await?
        .set_setting(name, value)
        .await?;
    Ok(())
}
pub async fn client_rename(name: &str) -> anyhow::Result<()> {
    let bus = zbus::Connection::session().await?;
    ServiceProxy::new(&bus).await?.rename(name).await?;
    Ok(())
}
pub async fn client_refresh() -> anyhow::Result<()> {
    let bus = zbus::Connection::session().await?;
    ServiceProxy::new(&bus).await?.refresh().await?;
    Ok(())
}
pub async fn serve(shared: Arc<Shared>) -> zbus::Result<zbus::Connection> {
    zbus::connection::Builder::session()
        .allow_name_replacements(false)
        .replace_existing_names(false)
        .name(BUS)
        .serve_at(PATH, Control(shared))
        .build()
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(start_paused = true)]
    async fn bounded_queue_disconnect_and_timeout() {
        let shared = Arc::new(Shared::default());
        let (guard, rx) = shared.connect();
        let mut requests = Vec::new();
        for _ in 0..8 {
            let s = shared.clone();
            requests.push(tokio::spawn(
                async move { s.request(Command::Refresh).await },
            ));
        }
        tokio::task::yield_now().await;
        assert!(
            shared
                .request(Command::Refresh)
                .await
                .unwrap_err()
                .contains("unavailable")
        );
        drop(guard);
        drop(rx);
        for task in requests {
            assert!(task.await.unwrap().is_err());
        }
        let (_guard, mut rx) = shared.connect();
        let s = shared.clone();
        let request = tokio::spawn(async move { s.request(Command::Refresh).await });
        let pending = rx.recv().await.unwrap();
        tokio::time::advance(Duration::from_secs(5)).await;
        assert!(request.await.unwrap().unwrap_err().contains("timed out"));
        assert!(pending.reply.is_closed());
    }
}
