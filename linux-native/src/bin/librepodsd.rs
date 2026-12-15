use clap::Parser;
use linux_native::{
    config::Config,
    control::{Shared, Status, serve},
    service,
};
use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
};
#[derive(Parser)]
#[command(about = "AirPods session service with native PipeWire capture")]
struct Args {
    /// Already-paired address; overrides the configuration file.
    #[arg(long)]
    device: Option<bluer::Address>,
    /// Configuration file (default: $XDG_CONFIG_HOME/librepods/config.json).
    #[arg(long)]
    config: Option<PathBuf>,
    /// Start with microphone permission disabled; clients may enable it later.
    #[arg(long)]
    disabled: bool,
}
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().init();
    let args = Args::parse();
    let config = match args.config {
        Some(path) => Config::load(&path)?,
        None => match Config::default_path() {
            Some(path) if path.try_exists()? => Config::load(&path)?,
            _ => Config::default(),
        },
    };
    let device=match args.device {Some(device)=>Some(device),None=>config.device.map(|d|d.parse()).transpose()?}
        .ok_or_else(||anyhow::anyhow!("choose a paired device with --device or config.json; librepodsctl devices lists paired devices"))?;
    let shared = Arc::new(Shared::with_recovery(config.recover_after_stop));
    shared.enabled.store(
        config.microphone_enabled && !args.disabled,
        Ordering::Release,
    );
    *shared.status.write().unwrap() = Status {
        device: device.to_string(),
        state: "starting".into(),
        ..Default::default()
    };
    let bus = serve(shared.clone()).await?;
    let battery = if config.publish_battery {
        let (tx, rx) = tokio::sync::watch::channel(None);
        *shared.battery.write().unwrap() = Some(tx);
        Some(tokio::spawn(linux_native::battery::run(rx, shared.clone())))
    } else {
        None
    };
    let media = if let Some(config) = config.media {
        config.validate()?;
        let (tx, rx) = tokio::sync::watch::channel(Default::default());
        *shared.media.write().unwrap() = Some(tx);
        let state = shared.clone();
        Some(tokio::spawn(async move {
            let result = linux_native::media::run(config, rx, state.clone()).await;
            if let Err(e) = &result {
                state
                    .status
                    .write()
                    .unwrap_or_else(|p| p.into_inner())
                    .media_error = e.to_string();
            }
            result
        }))
    } else {
        None
    };
    let s = shared.clone();
    let signals = tokio::spawn(async move {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("SIGTERM handler");
        tokio::select! {_=tokio::signal::ctrl_c()=>{},_=terminate.recv()=>{}}
        s.enabled.store(false, Ordering::Release);
        s.shutdown.store(true, Ordering::Release);
    });
    // Losing the session bus must release the headset, rather than leave an
    // uncontrollable daemon that could conflict with a replacement instance.
    let s = shared.clone();
    let monitor = tokio::spawn(async move {
        use futures::StreamExt;
        let mut messages = zbus::MessageStream::from(&bus);
        while let Some(message) = messages.next().await {
            if message.is_err() {
                break;
            }
        }
        s.enabled.store(false, Ordering::Release);
        s.shutdown.store(true, Ordering::Release);
    });
    let result = service::run(device, shared.clone()).await;
    shared.battery.write().unwrap().take();
    if let Some(task) = battery {
        task.await?;
    }
    shared.media.write().unwrap().take();
    if let Some(task) = media {
        match task.await {
            Ok(Ok(())) => {}
            other => tracing::warn!(result=?other,"Media policy ended with an error"),
        }
    }
    signals.abort();
    monitor.abort();
    result
}
