//! Private-server lifecycle probe: PipeWire only, never Bluetooth.
use linux_native::{
    audio::{Audio, Capture},
    control::Shared,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let shared = Arc::new(Shared::default());
    let mut backend = Audio::new("00:00:00:00:00:01".into(), shared);
    let start = Instant::now();
    let mut phase = 0;
    while start.elapsed() < Duration::from_secs(25) {
        backend.poll().await;
        let available = backend.health().available;
        match (phase, available) {
            (0, true) => {
                println!("READY");
                phase = 1;
            }
            (1, false) => {
                println!("LOST");
                phase = 2;
            }
            (2, true) => {
                println!("RECOVERED");
                phase = 3;
                break;
            }
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    backend.close().await;
    anyhow::ensure!(phase == 3, "backend failed to recover before deadline");
    Ok(())
}
