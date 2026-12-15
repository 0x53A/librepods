//! The audio backend may restart without taking down headset controls.
use crate::{
    control::Shared,
    source::Source,
    worker::{Message, Worker},
};
use anyhow::{Result, anyhow};
use std::{
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};
use tokio::{task::JoinHandle, time::timeout};
#[derive(Default, Clone)]
pub struct Health {
    pub available: bool,
    pub demand: bool,
    pub fault: bool,
    pub error: String,
    pub dropped: u64,
    pub underruns: u64,
}
#[allow(async_fn_in_trait)]
pub trait Capture {
    fn recover_idle_playback(&mut self);
    async fn poll(&mut self);
    fn health(&self) -> Health;
    async fn start(&mut self) -> Result<()>;
    fn push(&mut self, packet: Vec<u8>) -> Result<()>;
    async fn stop(&mut self) -> Result<()>;
}
struct Pipeline {
    source: Source,
    worker: Worker,
}
impl Pipeline {
    async fn close(self) {
        self.worker.close().await;
        let _ = tokio::task::spawn_blocking(move || drop(self.source)).await;
    }
}
pub struct Audio {
    recovery: Option<Arc<()>>,
    pipeline: Option<Pipeline>,
    opening: Option<JoinHandle<Result<Pipeline>>>,
    retry_at: Instant,
    error: String,
    address: String,
    shared: Arc<Shared>,
}
impl Audio {
    pub fn new(address: String, shared: Arc<Shared>) -> Self {
        Self {
            recovery: None,
            pipeline: None,
            opening: None,
            retry_at: Instant::now(),
            error: String::new(),
            address,
            shared,
        }
    }
    pub async fn close(mut self) {
        self.recovery = None;
        if let Some(p) = self.pipeline.take() {
            p.close().await;
        }
        // Do not detach a blocking startup: join it and dispose any completed source.
        if let Some(t) = self.opening.take()
            && let Ok(Ok(p)) = t.await
        {
            p.close().await;
        }
    }
    async fn send(&self, message: Message) -> Result<()> {
        let p = self
            .pipeline
            .as_ref()
            .ok_or_else(|| anyhow!("microphone backend unavailable"))?;
        timeout(Duration::from_secs(1), p.worker.tx.send(message)).await??;
        Ok(())
    }
}
impl Capture for Audio {
    fn recover_idle_playback(&mut self) {
        let Some(p) = &self.pipeline else { return };
        let activity = p.source.activity.clone();
        let address = self.address.clone();
        let shared = self.shared.clone();
        let token = Arc::downgrade(self.recovery.insert(Arc::new(())));
        tokio::task::spawn_blocking(move || {
            // Recheck immediately before the bound proxy command, after enumeration.
            let valid = || {
                let recording = shared.enabled.load(Ordering::Acquire)
                    && activity.demand.load(Ordering::Acquire);
                token.strong_count() != 0
                    && !shared.shutdown.load(Ordering::Acquire)
                    && !activity.failed.load(Ordering::Acquire)
                    && !recording
            };
            match crate::recovery::guarded_recovery(&address, true, valid) {
                Ok(report) => tracing::info!(action=%report.action, "Post-STOP playback recovery"),
                Err(e) => tracing::warn!(error=%e, "Post-STOP playback recovery skipped or failed"),
            }
        });
    }
    async fn poll(&mut self) {
        if self
            .pipeline
            .as_ref()
            .is_some_and(|p| p.source.activity.failed.load(Ordering::Acquire))
        {
            if let Some(p) = self.pipeline.take() {
                p.close().await;
            }
            self.error = "PipeWire disconnected; retrying microphone backend".into();
            self.retry_at = Instant::now() + Duration::from_secs(5);
        }
        if self.opening.as_ref().is_some_and(|t| t.is_finished()) {
            match self.opening.take().unwrap().await {
                Ok(Ok(p)) => {
                    self.pipeline = Some(p);
                    self.error.clear();
                }
                result => {
                    self.error = match result {
                        Ok(Err(e)) => e.to_string(),
                        Err(e) => e.to_string(),
                        _ => unreachable!(),
                    };
                    self.retry_at = Instant::now() + Duration::from_secs(5);
                }
            }
        }
        if self.pipeline.is_none() && self.opening.is_none() && Instant::now() >= self.retry_at {
            let address = self.address.clone();
            let shared = self.shared.clone();
            self.opening = Some(tokio::task::spawn_blocking(move || {
                let mut source = Source::open_with_permission(&address, shared.enabled.clone())?;
                source.activity.render.store(false, Ordering::Release);
                let worker = Worker::start(source.writer.take().unwrap(), shared)?;
                Ok(Pipeline { source, worker })
            }));
        }
    }
    fn health(&self) -> Health {
        match &self.pipeline {
            None => Health {
                error: if self.error.is_empty() {
                    "Connecting to PipeWire".into()
                } else {
                    self.error.clone()
                },
                ..Default::default()
            },
            Some(p) => Health {
                available: true,
                demand: p.source.activity.demand.load(Ordering::Acquire),
                fault: p.worker.fault.load(Ordering::Acquire),
                error: String::new(),
                dropped: p.source.metrics.dropped.load(Ordering::Relaxed),
                underruns: p.source.metrics.underruns.load(Ordering::Relaxed),
            },
        }
    }
    async fn start(&mut self) -> Result<()> {
        self.recovery = None;
        if let Some(p) = &self.pipeline {
            p.worker.fault.store(false, Ordering::Release);
        }
        let (reply, ready) = tokio::sync::oneshot::channel();
        self.send(Message::Start(reply)).await?;
        timeout(Duration::from_secs(1), ready)
            .await??
            .map_err(anyhow::Error::msg)?;
        if let Some(p) = &self.pipeline {
            p.source.activity.render.store(true, Ordering::Release);
        }
        Ok(())
    }
    fn push(&mut self, packet: Vec<u8>) -> Result<()> {
        let p = self
            .pipeline
            .as_ref()
            .ok_or_else(|| anyhow!("microphone backend unavailable"))?;
        p.worker
            .tx
            .try_send(Message::Audio(packet))
            .map_err(|_| anyhow!("decoder queue full or closed"))
    }
    async fn stop(&mut self) -> Result<()> {
        self.recovery = None;
        if let Some(p) = &self.pipeline {
            p.source.activity.render.store(false, Ordering::Release);
            self.send(Message::Stop).await?;
        }
        Ok(())
    }
}
