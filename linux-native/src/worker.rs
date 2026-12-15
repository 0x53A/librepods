//! Decoder thread owns all FFmpeg state. A bounded channel isolates socket reads.
use crate::{buffer::Writer, control::Shared, decoder::EldDecoder, protocol};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::mpsc;
pub enum Message {
    Start(tokio::sync::oneshot::Sender<Result<(), String>>),
    Audio(Vec<u8>),
    Stop,
}
pub struct Worker {
    pub tx: mpsc::Sender<Message>,
    pub fault: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Worker {
    pub fn start(mut output: Writer, shared: Arc<Shared>) -> anyhow::Result<Self> {
        // Validate the decoder before publishing an operational capture pipeline.
        let initial =
            EldDecoder::new().ok_or_else(|| anyhow::anyhow!("AAC-ELD decoder unavailable"))?;
        let (tx, mut rx) = mpsc::channel(16);
        let fault = Arc::new(AtomicBool::new(false));
        let f = fault.clone();
        let thread = std::thread::Builder::new()
            .name("airpods-decode".into())
            .spawn(move || {
                let mut decoder = initial;
                let mut active = false;
                let mut errors = 0;
                let mut pcm = Vec::with_capacity(4096);
                // Opt-in transport timing only; never log audio contents.
                let timing = std::env::var_os("LIBREPODS_TRACE_TIMING").is_some();
                let mut last_packet = std::time::Instant::now();
                while let Some(msg) = rx.blocking_recv() {
                    match msg {
                        Message::Start(reply) => {
                            active = false;
                            if reply.is_closed() {
                                output.reset();
                                continue;
                            }
                            output.reset();
                            errors = 0;
                            f.store(false, Ordering::Release);
                            if let Some(d) = EldDecoder::new() {
                                decoder = d;
                                active = reply.send(Ok(())).is_ok();
                            } else {
                                active = false;
                                f.store(true, Ordering::Release);
                                let _ = reply.send(Err("AAC-ELD decoder unavailable".into()));
                            }
                        }
                        Message::Stop => {
                            active = false;
                            output.reset();
                        }
                        Message::Audio(packet) if active => {
                            pcm.clear();
                            if let Ok(units) = protocol::access_units(&packet) {
                                for (_, unit) in units {
                                    if decoder.decode(unit, &mut pcm).is_none() {
                                        errors += 1;
                                        shared.decode_errors.fetch_add(1, Ordering::Relaxed);
                                        pcm.resize(pcm.len() + protocol::FRAME_SAMPLES, 0);
                                    } else {
                                        errors = 0;
                                    }
                                }
                            } else {
                                errors += 1;
                                shared.decode_errors.fetch_add(1, Ordering::Relaxed);
                            }
                            if timing {
                                tracing::info!(
                                    samples = pcm.len(),
                                    gap_us = last_packet.elapsed().as_micros() as u64,
                                    "capture timing"
                                );
                            }
                            last_packet = std::time::Instant::now();
                            if errors >= 20 {
                                active = false;
                                output.reset();
                                f.store(true, Ordering::Release);
                            } else {
                                output.push(&pcm);
                            }
                        }
                        _ => {}
                    }
                }
                output.reset();
            })?;
        Ok(Self {
            tx,
            fault,
            thread: Some(thread),
        })
    }
    pub async fn close(mut self) {
        drop(self.tx);
        if let Some(thread) = self.thread.take() {
            let _ = tokio::task::spawn_blocking(move || thread.join()).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn startup_acknowledges_decoder_and_malformed_stream_latches() {
        let (writer, _reader) = crate::buffer::channel();
        let shared = Arc::new(Shared::default());
        let worker = Worker::start(writer, shared.clone()).unwrap();
        let (reply, ready) = tokio::sync::oneshot::channel();
        worker.tx.send(Message::Start(reply)).await.unwrap();
        ready.await.unwrap().unwrap();
        for _ in 0..20 {
            worker
                .tx
                .send(Message::Audio(vec![4, 0, 4, 0, 0x58, 0, 1, 0]))
                .await
                .unwrap();
        }
        // STOP is ordered after the malformed input and leaves the fault latched.
        worker.tx.send(Message::Stop).await.unwrap();
        let fault = worker.fault.clone();
        worker.close().await;
        assert!(fault.load(Ordering::Acquire));
        assert_eq!(shared.decode_errors.load(Ordering::Relaxed), 20);
    }
}
