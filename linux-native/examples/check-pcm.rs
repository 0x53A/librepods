//! Validate the private PipeWire test capture without additional dependencies.
fn main() -> anyhow::Result<()> {
    let bytes = std::fs::read(std::env::args().nth(1).expect("PCM path"))?;
    let rate: usize = std::env::args()
        .nth(2)
        .unwrap_or_else(|| "64000".into())
        .parse()?;
    let samples: Vec<i16> = bytes
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect();
    let first = samples
        .iter()
        .position(|v| v.unsigned_abs() > 100)
        .ok_or_else(|| anyhow::anyhow!("capture is silent"))?;
    let take = rate.min(samples.len() - first);
    anyhow::ensure!(take >= rate / 2, "capture too short");
    let signal = &samples[first..first + take];
    let crossings = signal.windows(2).filter(|s| s[0] <= 0 && s[1] > 0).count();
    let hz = crossings as f64 * rate as f64 / take as f64;
    let rms = (signal.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / take as f64).sqrt();
    anyhow::ensure!(
        (900. ..1100.).contains(&hz),
        "incorrect tone frequency {hz}"
    );
    anyhow::ensure!((4000. ..6500.).contains(&rms), "incorrect amplitude {rms}");
    let mut silence = 0;
    let mut longest = 0;
    let mut end = 0;
    for (i, s) in samples.iter().enumerate().skip(first) {
        if s.unsigned_abs() <= 1 {
            silence += 1;
            if silence > longest {
                longest = silence;
                end = i;
            }
        } else {
            silence = 0;
        }
    }
    anyhow::ensure!(longest >= rate / 4, "permission gate did not mute output");
    anyhow::ensure!(
        samples[end..]
            .iter()
            .filter(|s| s.unsigned_abs() > 100)
            .count()
            > rate / 4,
        "audio did not resume after enabling permission"
    );
    println!(
        "Native source capture passed: {hz:.1} Hz, RMS {rms:.1}, {} frames",
        samples.len()
    );
    Ok(())
}
