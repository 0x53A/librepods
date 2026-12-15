//! Bounded SPSC PCM transport. The consumer performs no allocation or blocking.
use ringbuf::{HeapCons, HeapProd, HeapRb, traits::*};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
// Real Pro 2 delivery arrives in 30 ms batches with >150 ms cumulative jitter.
// Reserve 160 ms plus the current output block before starting playback.
const TARGET: usize = 10240;
const CAPACITY: usize = 32768;
const TAPS: usize = 32;
const PHASES: usize = 256;
#[derive(Default)]
pub struct Metrics {
    pub underruns: AtomicU64,
    pub dropped: AtomicU64,
}
pub struct Writer {
    tx: HeapProd<i16>,
    flush: Arc<AtomicBool>,
    pub metrics: Arc<Metrics>,
}
pub struct Reader {
    rx: HeapCons<i16>,
    flush: Arc<AtomicBool>,
    metrics: Arc<Metrics>,
    primed: bool,
    history: [f32; TAPS],
    filter: Box<[[f32; TAPS]]>,
    phase: f64,
    ratio: f64,
}
pub fn channel() -> (Writer, Reader) {
    let (tx, rx) = HeapRb::new(CAPACITY).split();
    let flush = Arc::new(AtomicBool::new(false));
    let metrics = Arc::new(Metrics::default());
    (
        Writer {
            tx,
            flush: flush.clone(),
            metrics: metrics.clone(),
        },
        Reader {
            rx,
            flush,
            metrics,
            primed: false,
            history: [0.; TAPS],
            filter: make_filter(),
            phase: 0.,
            ratio: 1.,
        },
    )
}
impl Writer {
    pub fn push(&mut self, pcm: &[i16]) {
        let written = self.tx.push_slice(pcm);
        self.metrics
            .dropped
            .fetch_add((pcm.len() - written) as u64, Ordering::Relaxed);
    }
    pub fn reset(&self) {
        self.flush.store(true, Ordering::Release);
    }
}
// Precompute a normalized Blackman-windowed sinc bank outside the realtime path.
fn make_filter() -> Box<[[f32; TAPS]]> {
    (0..=PHASES)
        .map(|phase| {
            let mut taps = [0.; TAPS];
            for (i, tap) in taps.iter_mut().enumerate() {
                let x = i as f64 - (TAPS / 2 - 1) as f64 - phase as f64 / PHASES as f64;
                let a = std::f64::consts::PI * x * 0.94;
                let sinc = if a.abs() < 1e-12 { 1. } else { a.sin() / a };
                let w = (x / (TAPS / 2) as f64).clamp(-1., 1.) * std::f64::consts::PI;
                *tap = (sinc * (0.42 + 0.5 * w.cos() + 0.08 * (2. * w).cos())) as f32;
            }
            let sum: f32 = taps.iter().sum();
            for t in &mut taps {
                *t /= sum;
            }
            taps
        })
        .collect::<Vec<_>>()
        .into_boxed_slice()
}
impl Reader {
    pub fn discard(&mut self) {
        self.rx.clear();
        self.primed = false;
        self.phase = 0.;
        self.ratio = 1.;
    }
    /// Slight adaptive resampling follows independent Bluetooth and graph clocks.
    /// Large discontinuities are dropped, never accumulated as growing latency.
    pub fn render(&mut self, bytes: &mut [u8]) {
        bytes.fill(0);
        if self.flush.swap(false, Ordering::AcqRel) {
            self.discard();
            return;
        }
        let frames = bytes.len() / 2;
        let reservoir = TARGET.saturating_add(frames).min(CAPACITY);
        let len = self.rx.occupied_len();
        if len > reservoir.saturating_add(TARGET * 2) {
            let drop = len - reservoir;
            self.rx.skip(drop);
            self.metrics
                .dropped
                .fetch_add(drop as u64, Ordering::Relaxed);
            self.primed = false;
        }
        if !self.primed {
            if self.rx.occupied_len() < reservoir {
                return;
            }
            for sample in &mut self.history {
                *sample = self.rx.try_pop().unwrap_or(0) as f32;
            }
            self.phase = 0.;
            self.primed = true;
        }
        let error = (self.rx.occupied_len() as f64 - frames as f64 - TARGET as f64) / TARGET as f64;
        self.ratio += ((1. + (error * 0.001).clamp(-0.001, 0.001)) - self.ratio)
            * (frames as f64 / 24000.).clamp(0., 1.);
        for chunk in bytes.chunks_exact_mut(2) {
            let position = self.phase * PHASES as f64;
            let index = (position as usize).min(PHASES - 1);
            let fraction = (position - index as f64) as f32;
            let mut sample = 0.;
            for (i, x) in self.history.iter().enumerate() {
                let a = self.filter[index][i];
                let b = self.filter[index + 1][i];
                sample += x * (a + (b - a) * fraction);
            }
            let value = sample.round().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
            chunk.copy_from_slice(&value.to_le_bytes());
            self.phase += self.ratio;
            while self.phase >= 1. {
                self.phase -= 1.;
                match self.rx.try_pop() {
                    Some(v) => {
                        self.history.rotate_left(1);
                        self.history[TAPS - 1] = v as f32;
                    }
                    None => {
                        self.primed = false;
                        self.metrics.underruns.fetch_add(1, Ordering::Relaxed);
                        return;
                    }
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn underrun_is_silence_and_restart_discards_old_audio() {
        let (mut w, mut r) = channel();
        let mut out = [255; 960];
        r.render(&mut out);
        assert!(out.iter().all(|b| *b == 0));
        w.push(&vec![1234; TARGET * 2]);
        r.render(&mut out);
        assert_eq!(i16::from_le_bytes([out[0], out[1]]), 1234);
        w.reset();
        r.render(&mut out);
        assert!(out.iter().all(|b| *b == 0));
    }
    #[test]
    fn overloaded_producer_is_bounded_and_recovers() {
        let (mut w, mut r) = channel();
        w.push(&vec![7; CAPACITY * 2]);
        assert_eq!(w.metrics.dropped.load(Ordering::Relaxed), CAPACITY as u64);
        let mut out = [0; 960];
        r.render(&mut out);
        assert_eq!(i16::from_le_bytes([out[0], out[1]]), 7);
    }
}

#[cfg(test)]
mod quality_tests {
    use super::*;
    #[test]
    fn sinc_filter_preserves_speech_band_and_dc_at_every_phase() {
        let filter = make_filter();
        for taps in filter.iter() {
            assert!((taps.iter().sum::<f32>() - 1.).abs() < 0.00001);
            for frequency in [1000., 8000., 16000.] {
                let phase = 2. * std::f32::consts::PI * frequency / 64000.;
                let re: f32 = taps
                    .iter()
                    .enumerate()
                    .map(|(i, t)| t * (phase * i as f32).cos())
                    .sum();
                let im: f32 = taps
                    .iter()
                    .enumerate()
                    .map(|(i, t)| t * (phase * i as f32).sin())
                    .sum();
                assert!((re.hypot(im) - 1.).abs() < 0.01, "passband attenuation");
            }
        }
    }
    #[test]
    fn physical_pro2_packet_jitter_does_not_drop_or_underrun() {
        // Timing-only fixture: 1920 samples per packet, recorded on A2698.
        // No microphone contents are retained. Render 20 ms graph blocks.
        let gaps: Vec<u64> = include_str!("../tests/pro2-packet-gaps-us.txt")
            .lines()
            .map(|s| s.parse().unwrap())
            .collect();
        let (mut w, mut r) = channel();
        let mut arrival = 0;
        let mut render = 0;
        let mut out = [0; 2560];
        w.push(&[1234; 1920]);
        for gap in gaps {
            arrival += gap;
            while render < arrival {
                r.render(&mut out);
                render += 20_000;
            }
            w.push(&[1234; 1920]);
        }
        assert!(r.primed);
        assert_eq!(w.metrics.underruns.load(Ordering::Relaxed), 0);
        assert_eq!(w.metrics.dropped.load(Ordering::Relaxed), 0);
    }
    #[test]
    fn independent_clocks_remain_bounded_without_underruns() {
        for drift in [-0.0004, 0.0004] {
            let (mut w, mut r) = channel();
            w.push(&vec![1000; TARGET]);
            let mut incoming = 0.;
            let mut output = [0; 960];
            for _ in 0..8000 {
                incoming += 480. * (1. + drift);
                let count = incoming as usize;
                incoming -= count as f64;
                w.push(&vec![1000; count]);
                r.render(&mut output);
            }
            assert_eq!(w.metrics.underruns.load(Ordering::Relaxed), 0);
            assert_eq!(w.metrics.dropped.load(Ordering::Relaxed), 0);
            assert!(r.rx.occupied_len() > TARGET / 2 && r.rx.occupied_len() < TARGET * 2);
        }
    }
}
