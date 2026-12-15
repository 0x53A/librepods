//! Isolated integration-test source, never opens Bluetooth.
use linux_native::{protocol::RATE, source::Source};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
fn main() -> anyhow::Result<()> {
    let permission = Arc::new(AtomicBool::new(true));
    let mut source = Source::open_with_permission("00:00:00:00:00:00", permission.clone())?;
    let mut writer = source.writer.take().unwrap();
    let start = Instant::now();
    let mut phase = 0f32;
    let step = std::f32::consts::TAU * 1000. / RATE as f32;
    let mut block = [0i16; 480];
    let mut next = Instant::now();
    let mut seen_demand = false;
    let mut seen_idle_after = false;
    while start.elapsed() < Duration::from_secs(6) {
        permission.store(
            !(1.5..2.0).contains(&start.elapsed().as_secs_f64()),
            Ordering::Release,
        );
        if source.activity.failed.load(Ordering::Acquire) {
            anyhow::bail!("PipeWire failed");
        }
        if source.activity.demand.load(Ordering::Acquire) {
            seen_demand = true;
            for x in &mut block {
                *x = (phase.sin() * 8000.) as i16;
                phase = (phase + step) % std::f32::consts::TAU;
            }
            writer.push(&block);
        } else if seen_demand {
            seen_idle_after = true;
        }
        next += Duration::from_micros(7500);
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
    }
    anyhow::ensure!(seen_demand, "source was never activated");
    anyhow::ensure!(
        seen_idle_after,
        "source remained active after recorder closed"
    );
    drop(source);
    println!("Demand, idle transition and clean source shutdown passed");
    Ok(())
}
