//! Run under dbus-run-session, never the desktop session bus.
use linux_native::control::{Shared, Status, client_enable, client_status, serve};
use std::sync::{Arc, atomic::Ordering};
static BUS_TEST: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
#[tokio::test]
#[ignore = "requires private bus: dbus-run-session -- cargo test --test control -- --ignored"]
async fn ipc_and_singleton_lifetime() {
    let _bus_test = BUS_TEST.lock().await;
    assert_eq!(
        std::env::var("LIBREPODS_PRIVATE_BUS_TEST").as_deref(),
        Ok("1")
    );
    let shared = Arc::new(Shared::default());
    *shared.status.write().unwrap() = Status {
        device: "test".into(),
        state: "ready".into(),
        ..Default::default()
    };
    let bus = serve(shared.clone()).await.unwrap();
    assert_eq!(client_status().await.unwrap().device, "test");
    client_enable(true).await.unwrap();
    assert!(shared.enabled.load(Ordering::Acquire));
    assert!(client_status().await.unwrap().enabled);
    assert!(serve(Arc::new(Shared::default())).await.is_err());
    client_enable(false).await.unwrap();
    assert!(!shared.enabled.load(Ordering::Acquire));
    drop(bus);
}

#[tokio::test]
#[ignore = "requires private bus"]
async fn validated_device_requests_cross_dbus_and_keep_observed_state() {
    let _bus_test = BUS_TEST.lock().await;
    use linux_native::control::{ServiceProxy, client_rename, client_setting};
    // This test is run with --test-threads=1: the singleton name is intentional.
    assert_eq!(
        std::env::var("LIBREPODS_PRIVATE_BUS_TEST").as_deref(),
        Ok("1")
    );
    let shared = Arc::new(Shared::default());
    let bus = serve(shared.clone()).await.unwrap();
    let proxy = ServiceProxy::new(&bus).await.unwrap();
    assert_eq!(proxy.api_version().await.unwrap(), 1);
    assert!(client_setting("noise-control", "anc").await.is_err());
    assert!(client_setting("noise-control", "invalid").await.is_err());
    assert!(client_rename("bad\0name").await.is_err());
    let (guard, mut commands) = shared.connect();
    let request = tokio::spawn(async { client_setting("noise-control", "anc").await });
    let cmd = commands.recv().await.unwrap();
    assert_eq!(cmd.command.packet(), [4, 0, 4, 0, 9, 0, 13, 2, 0, 0, 0]);
    cmd.reply.send(Ok(())).unwrap();
    request.await.unwrap().unwrap();
    assert!(client_status().await.unwrap().headset.settings.is_empty());
    drop(guard);
    assert!(!client_status().await.unwrap().connected);
    drop(bus);
}
