//! Synthetic UI fixture. Requires a private session bus; no device/audio access.
use linux_native::{
    control::{Shared, Status, serve},
    settings::{self, Battery},
};
use std::{
    collections::BTreeMap,
    sync::{Arc, atomic::Ordering},
};
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    anyhow::ensure!(
        std::env::var("LIBREPODS_PRIVATE_BUS_TEST").as_deref() == Ok("1"),
        "run on a private test bus"
    );
    let shared = Arc::new(Shared::default());
    shared.enabled.store(true, Ordering::Release);
    let (_session, mut requests) = shared.connect();
    let mut status = Status {
        device: "00:00:00:00:00:00".into(),
        connected: true,
        state: "ready".into(),
        ..Default::default()
    };
    status.headset.information = BTreeMap::from([
        ("name".into(), "AirPods Pro 2 — test fixture".into()),
        ("model".into(), "A3048".into()),
        ("firmware".into(), "Synthetic".into()),
    ]);
    for (name, percent) in [("left", 83), ("right", 81), ("case", 64)] {
        status.headset.batteries.insert(
            name.into(),
            Battery {
                percent: Some(percent),
                state: "discharging".into(),
            },
        );
    }
    status.headset.ears = Some(["in-ear".into(), "in-ear".into()]);
    for (name, value) in [
        ("noise-control", "anc"),
        ("conversation-awareness", "on"),
        ("personalized-volume", "off"),
        ("allow-off", "on"),
        ("adaptive-strength", "50"),
        ("noise-cycle", "anc,transparency"),
    ] {
        settings::apply(
            &settings::Command::setting(name, value)?.packet(),
            &mut status.headset,
        )?;
    }
    *shared.status.write().unwrap() = status;
    let _bus = serve(shared.clone()).await?;
    while let Some(request) = requests.recv().await {
        let mut state = shared.status.write().unwrap();
        if let settings::Command::Rename(name) = &request.command {
            state
                .headset
                .information
                .insert("name".into(), name.clone());
        } else {
            settings::apply(&request.command.packet(), &mut state.headset)?;
        }
        let _ = request.reply.send(Ok(()));
    }
    Ok(())
}
