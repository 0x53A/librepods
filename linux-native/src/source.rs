//! Standalone native PipeWire source. No FIFO, Pulse modules, or server plugin.
use crate::{buffer, demand::Demand, protocol::RATE};
use anyhow::{Result, anyhow};
use pipewire as pw;
use pw::{properties::properties, spa};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;
use std::{cell::RefCell, collections::HashMap, rc::Rc};
#[derive(Default)]
pub struct Activity {
    pub demand: AtomicBool,
    pub failed: AtomicBool,
    pub render: AtomicBool,
}
pub struct Source {
    quit: pw::channel::Sender<()>,
    thread: Option<std::thread::JoinHandle<()>>,
    pub activity: Arc<Activity>,
    pub writer: Option<buffer::Writer>,
    pub metrics: Arc<buffer::Metrics>,
}
impl Source {
    /// Call from a blocking worker. Success means PipeWire published the stream (Paused or Streaming).
    pub fn open(address: &str) -> Result<Self> {
        Self::open_with_permission(address, Arc::new(AtomicBool::new(true)))
    }
    pub fn open_with_permission(address: &str, permission: Arc<AtomicBool>) -> Result<Self> {
        let (writer, reader) = buffer::channel();
        let metrics = writer.metrics.clone();
        let activity = Arc::new(Activity {
            render: AtomicBool::new(true),
            ..Default::default()
        });
        let a = activity.clone();
        let (quit, rx) = pw::channel::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let address = address.replace(':', "_");
        let thread = std::thread::Builder::new()
            .name("airpods-pipewire".into())
            .spawn(move || {
                if let Err(e) = run(
                    reader,
                    rx,
                    a.clone(),
                    ready_tx.clone(),
                    &address,
                    permission,
                ) {
                    a.failed.store(true, Ordering::Release);
                    let _ = ready_tx.try_send(Err(e.to_string()));
                }
            })?;
        let source = Self {
            quit,
            thread: Some(thread),
            activity,
            writer: Some(writer),
            metrics,
        };
        match ready_rx.recv_timeout(Duration::from_secs(8)) {
            Ok(Ok(())) => Ok(source),
            Ok(Err(e)) => Err(anyhow!(e)),
            Err(e) => Err(anyhow!("PipeWire source startup: {e}")),
        }
    }
}
impl Drop for Source {
    fn drop(&mut self) {
        let _ = self.quit.send(());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
fn run(
    reader: buffer::Reader,
    rx: pw::channel::Receiver<()>,
    activity: Arc<Activity>,
    ready: mpsc::SyncSender<Result<(), String>>,
    address: &str,
    permission: Arc<AtomicBool>,
) -> Result<()> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;
    let stream = pw::stream::StreamBox::new(
        &core,
        "AirPods microphone",
        properties! {
            *pw::keys::MEDIA_TYPE=>"Audio", *pw::keys::MEDIA_CATEGORY=>"Capture",
            *pw::keys::MEDIA_CLASS=>"Audio/Source",
            *pw::keys::NODE_NAME=>format!("librepods_mic_{address}"),
            *pw::keys::NODE_DESCRIPTION=>"AirPods high-quality microphone",
            "node.virtual"=>"false", "node.pause-on-idle"=>"true",
            "node.latency"=>"480/64000", "device.api"=>"librepods",
            "api.bluez5.address"=>address.replace('_',":"),
        },
    )?;
    let graph = Rc::new(RefCell::new(Demand::default()));
    let links = Rc::new(RefCell::new(HashMap::new()));
    let registry = core.get_registry_rc()?;
    let reg = registry.clone();
    let graph_added = graph.clone();
    let graph_removed = graph.clone();
    let links_added = links.clone();
    let links_removed = links.clone();
    let activity_added = activity.clone();
    let activity_removed = activity.clone();
    let _registry_listener = registry
        .add_listener_local()
        .global(move |global| {
            if global.type_ != pw::types::ObjectType::Link {
                return;
            }
            let Ok(link) = reg.bind::<pw::link::Link, _>(global) else {
                return;
            };
            let graph = graph_added.clone();
            let activity = activity_added.clone();
            let listener = link
                .add_listener_local()
                .info(move |info| {
                    let mut graph = graph.borrow_mut();
                    graph.link(
                        info.id(),
                        info.output_node_id(),
                        matches!(info.state(), pw::link::LinkState::Active),
                    );
                    activity.demand.store(graph.active(), Ordering::Release);
                })
                .register();
            // Drop listener before its proxy. Both live until registry removal.
            links_added.borrow_mut().insert(global.id, (listener, link));
        })
        .global_remove(move |id| {
            links_removed.borrow_mut().remove(&id);
            let mut graph = graph_removed.borrow_mut();
            graph.remove(id);
            activity_removed
                .demand
                .store(graph.active(), Ordering::Release);
        })
        .register();
    let a = activity.clone();
    let capture = activity.clone();
    let _listener = stream
        .add_local_listener_with_user_data(reader)
        .state_changed(move |stream, _, _, state| {
            let mut graph = graph.borrow_mut();
            graph.node = Some(stream.node_id());
            graph.streaming = matches!(state, pw::stream::StreamState::Streaming);
            a.demand.store(graph.active(), Ordering::Release);
            match state {
                pw::stream::StreamState::Paused | pw::stream::StreamState::Streaming => {
                    let _ = ready.try_send(Ok(()));
                }
                pw::stream::StreamState::Error(e) => {
                    a.failed.store(true, Ordering::Release);
                    let _ = ready.try_send(Err(e.to_string()));
                }
                _ => {}
            }
        })
        .process(move |stream, reader| {
            let Some(mut buf) = stream.dequeue_buffer() else {
                return;
            };
            let requested = buf.requested() as usize;
            let Some(data) = buf.datas_mut().first_mut() else {
                return;
            };
            let Some(bytes) = data.data() else { return };
            let frames = if requested == 0 {
                bytes.len() / 2
            } else {
                requested.min(bytes.len() / 2)
            };
            if permission.load(Ordering::Acquire)
                && capture.render.load(Ordering::Acquire)
                && capture.demand.load(Ordering::Acquire)
            {
                reader.render(&mut bytes[..frames * 2]);
            } else {
                reader.discard();
                bytes[..frames * 2].fill(0);
            }
            let chunk = data.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = 2;
            *chunk.size_mut() = (frames * 2) as u32;
        })
        .register()?;
    let mut format = spa::param::audio::AudioInfoRaw::new();
    format.set_format(spa::param::audio::AudioFormat::S16LE);
    format.set_rate(RATE);
    format.set_channels(1);
    let values = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(spa::pod::Object {
            type_: spa::sys::SPA_TYPE_OBJECT_Format,
            id: spa::sys::SPA_PARAM_EnumFormat,
            properties: format.into(),
        }),
    )
    .map_err(|e| anyhow!("format: {e:?}"))?
    .0
    .into_inner();
    let mut params = [spa::pod::Pod::from_bytes(&values).ok_or_else(|| anyhow!("format pod"))?];
    stream.connect(
        spa::utils::Direction::Output,
        None,
        pw::stream::StreamFlags::MAP_BUFFERS | pw::stream::StreamFlags::RT_PROCESS,
        &mut params,
    )?;
    let ml = mainloop.clone();
    let _receiver = rx.attach(mainloop.loop_(), move |_| ml.quit());
    let a = activity.clone();
    let ml = mainloop.clone();
    let _core_listener = core
        .add_listener_local()
        .error(move |_, _, _, _| {
            a.failed.store(true, Ordering::Release);
            ml.quit();
        })
        .register();
    mainloop.run();
    activity.demand.store(false, Ordering::Release);
    Ok(())
}
