//! Native BlueZ provider contract, exercised only on a private session bus.
use linux_native::battery::{OBJECT, Observation, ROOT, Reporter};
use std::sync::{Arc, Mutex};
use zbus::OwnedObjectPath;
struct Manager(Arc<Mutex<Vec<String>>>);
#[zbus::interface(name = "org.bluez.BatteryProviderManager1")]
impl Manager {
    fn register_battery_provider(&self, path: OwnedObjectPath) {
        self.0.lock().unwrap().push(format!("register:{path}"));
    }
    fn unregister_battery_provider(&self, path: OwnedObjectPath) {
        self.0.lock().unwrap().push(format!("unregister:{path}"));
    }
}
#[tokio::test]
#[ignore = "requires private session bus"]
async fn native_provider_uses_selected_adapter_and_preserves_zero() {
    assert_eq!(
        std::env::var("LIBREPODS_PRIVATE_BUS_TEST").as_deref(),
        Ok("1")
    );
    let calls = Arc::new(Mutex::new(Vec::new()));
    let _bluez = zbus::connection::Builder::session()
        .name("org.bluez")
        .serve_at("/org/bluez/hci9", Manager(calls.clone()))
        .build()
        .await
        .unwrap();
    let client = zbus::Connection::session().await.unwrap();
    let owner = client.unique_name().unwrap().to_string();
    let observation = Observation {
        device: "/org/bluez/hci9/dev_00_00_00_00_00_00".into(),
        percentage: 0,
    };
    let reporter = Reporter::register_on(client.clone(), &observation)
        .await
        .unwrap();
    assert_eq!(*calls.lock().unwrap(), [format!("register:{ROOT}")]);
    let proxy = zbus::Proxy::new(
        &client,
        owner.as_str(),
        OBJECT,
        "org.bluez.BatteryProvider1",
    )
    .await
    .unwrap();
    assert_eq!(proxy.get_property::<u8>("Percentage").await.unwrap(), 0);
    assert_eq!(
        proxy
            .get_property::<OwnedObjectPath>("Device")
            .await
            .unwrap()
            .as_str(),
        observation.device
    );
    reporter.update(75).await.unwrap();
    // Use Get directly so this also exercises the exported object after mutation.
    let properties = zbus::fdo::PropertiesProxy::builder(&client)
        .destination(owner.as_str())
        .path(OBJECT)
        .build()
        .await
        .unwrap();
    let value = properties
        .get(
            zbus::names::InterfaceName::try_from("org.bluez.BatteryProvider1").unwrap(),
            "Percentage",
        )
        .await
        .unwrap();
    assert_eq!(u8::try_from(value).unwrap(), 75);
    assert!(reporter.update(127).await.is_err());
    reporter.close().await;
    assert_eq!(
        calls.lock().unwrap().last().unwrap(),
        &format!("unregister:{ROOT}")
    );
}
