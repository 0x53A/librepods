use crate::{
    audio::{Audio, Capture},
    control::{Request, Shared},
    policy::{Action, Policy},
    protocol, settings,
};
use anyhow::{Context, Result, bail};
use bluer::{
    Address, AddressType,
    l2cap::{SeqPacket, Socket, SocketAddr},
};
use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tokio::{
    sync::mpsc,
    time::{Instant, sleep, timeout},
};
const IO_TIMEOUT: Duration = Duration::from_secs(3);
#[allow(async_fn_in_trait)]
trait Transport {
    async fn send(&self, packet: &[u8]) -> std::io::Result<usize>;
    async fn recv(&self, packet: &mut [u8]) -> std::io::Result<usize>;
}
impl Transport for SeqPacket {
    async fn send(&self, p: &[u8]) -> std::io::Result<usize> {
        SeqPacket::send(self, p).await
    }
    async fn recv(&self, p: &mut [u8]) -> std::io::Result<usize> {
        SeqPacket::recv(self, p).await
    }
}
async fn send(socket: &impl Transport, packet: &[u8]) -> Result<()> {
    if timeout(IO_TIMEOUT, socket.send(packet)).await?? != packet.len() {
        bail!("short sequenced-packet write");
    }
    Ok(())
}
async fn handshake(socket: &impl Transport) -> Result<settings::DeviceState> {
    let mut initial = settings::DeviceState::default();
    let mut buffer = vec![0; 65535];
    // Keep receiving during paced initialization: metadata can precede subscription.
    // Do not require an undocumented acknowledgement shape from every firmware.
    for packet in [protocol::HANDSHAKE, protocol::FEATURES] {
        send(socket, packet).await?;
        let until = tokio::time::Instant::now() + Duration::from_millis(200);
        loop {
            match tokio::time::timeout_at(until, socket.recv(&mut buffer)).await {
                Err(_) => break,
                Ok(Err(e)) => return Err(e.into()),
                Ok(Ok(0)) => bail!("AACP closed during initialization"),
                Ok(Ok(n)) => {
                    let _ = settings::apply(&buffer[..n], &mut initial);
                }
            }
        }
    }
    send(socket, protocol::NOTIFICATIONS).await?;
    Ok(initial)
}
/// Enumerate existing paired devices only. Prefer a connected adapter over stale
/// cached entries on other adapters; never scan, pair, power radios or Connect.
async fn wait_for_device(address: Address) -> Result<(Address, String)> {
    let session = bluer::Session::new().await?;
    loop {
        let mut paired = false;
        for name in session.adapter_names().await? {
            let adapter = session.adapter(&name)?;
            if !adapter.device_addresses().await?.contains(&address) {
                continue;
            }
            let device = adapter.device(address)?;
            if !device.is_paired().await? {
                continue;
            }
            paired = true;
            if device.is_connected().await? {
                return Ok((
                    adapter.address().await?,
                    format!(
                        "/org/bluez/{name}/dev_{}",
                        address.to_string().replace(':', "_")
                    ),
                ));
            }
        }
        if !paired {
            bail!("selected device is not paired; use system Bluetooth settings");
        }
        sleep(Duration::from_secs(2)).await;
    }
}
pub async fn paired_devices() -> Result<Vec<(String, String)>> {
    let session = bluer::Session::new().await?;
    let mut out = std::collections::BTreeMap::new();
    for name in session.adapter_names().await? {
        let adapter = session.adapter(&name)?;
        for address in adapter.device_addresses().await? {
            let device = adapter.device(address)?;
            if device.is_paired().await? {
                out.insert(address.to_string(), device.alias().await?);
            }
        }
    }
    Ok(out.into_iter().collect())
}
pub async fn run(address: Address, shared: Arc<Shared>) -> Result<()> {
    let mut retry = 1u64;
    while !shared.shutdown.load(Ordering::Acquire) {
        shared.update("waiting", "");
        let result = tokio::select! {r=wait_for_device(address)=>r,_=wait_shutdown(&shared)=>break};
        match result {
            Err(e) => shared.update("disconnected", &e.to_string()),
            Ok((local, device_path)) => {
                shared.update("connecting", "");
                let began = Instant::now();
                if let Err(e) = connection(address, local, device_path, shared.clone()).await {
                    tracing::warn!(error=%format!("{e:#}"),"AirPods session ended");
                    shared.update("disconnected", &format!("{e:#}"));
                }
                if began.elapsed() >= Duration::from_secs(30) {
                    retry = 1;
                }
            }
        }
        tokio::select! {_=sleep(Duration::from_secs(retry))=>{},_=wait_shutdown(&shared)=>break}
        retry = (retry * 2).min(30);
    }
    shared.update("stopped", "");
    Ok(())
}
async fn wait_shutdown(shared: &Shared) {
    while !shared.shutdown.load(Ordering::Acquire) {
        sleep(Duration::from_millis(50)).await;
    }
}
async fn connection(
    address: Address,
    local: Address,
    device_path: String,
    shared: Arc<Shared>,
) -> Result<()> {
    let (socket, initial) = tokio::select! {
        result=async {
            let socket=Socket::new_seq_packet()?;
            socket.bind(SocketAddr::new(local,AddressType::BrEdr,0))?;
            let socket=timeout(IO_TIMEOUT,socket.connect(SocketAddr::new(address,AddressType::BrEdr,0x1001))).await??;
            let initial=handshake(&socket).await.context("AACP initialization")?;Ok::<_,anyhow::Error>((socket,initial))
        }=>result?,
        _=wait_shutdown(&shared)=>return Ok(()),
    };
    let (session, mut commands) = shared.connect();
    {
        let mut s = shared.status.write().unwrap_or_else(|p| p.into_inner());
        s.headset = initial;
        shared.publish_media(&s);
        s.bluez_path = device_path;
        shared.publish_battery(&s);
    }
    let mut audio = Audio::new(address.to_string(), shared.clone());
    let mut wire_capture = false;
    let result = session_loop(
        &socket,
        &mut audio,
        &shared,
        &mut commands,
        &mut wire_capture,
    )
    .await;
    drop(session);
    drop(commands);
    // Only stop a capture we started (including an uncertain START write).
    let _ = audio.stop().await;
    if wire_capture {
        let result = send(&socket, protocol::STOP).await;
        tracing::info!(
            event = "microphone-stop",
            reason = "connection-cleanup",
            success = result.is_ok(),
            "AACP cleanup STOP attempted"
        );
    }
    audio.close().await;
    result
}
async fn execute(socket: &impl Transport, request: Request) -> Result<()> {
    if request.reply.is_closed() || tokio::time::Instant::now() >= request.deadline {
        return Ok(());
    }
    let result = send(socket, &request.command.packet()).await;
    let _ = request
        .reply
        .send(result.as_ref().map(|_| ()).map_err(|e| e.to_string()));
    result
}
// Count late SDUs without decoding or retaining audio. Socket receipt timing
// includes buffering on the host and cannot prove when firmware changed state.
#[derive(Default)]
struct StopTrace {
    sent: Option<Instant>,
    packets: u64,
    last_us: u64,
}
impl StopTrace {
    fn packet(&mut self) {
        if let Some(sent) = self.sent {
            self.packets += 1;
            self.last_us = sent.elapsed().as_micros() as u64;
        }
    }
    fn finish(&mut self) {
        if let Some(sent) = self.sent.take() {
            tracing::info!(
                window_ms = sent.elapsed().as_millis() as u64,
                packets = self.packets,
                last_packet_us = self.last_us,
                "AACP audio after STOP"
            );
        }
    }
}
impl Drop for StopTrace {
    fn drop(&mut self) {
        self.finish();
    }
}
async fn session_loop(
    socket: &impl Transport,
    audio: &mut impl Capture,
    shared: &Shared,
    commands: &mut mpsc::Receiver<Request>,
    wire_capture: &mut bool,
) -> Result<()> {
    let mut policy = Policy::default();
    let mut last_audio = Instant::now();
    let mut buffer = vec![0; 65535];
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut error = String::new();
    let mut queue_fault = false;
    let mut recovery_due = None;
    let mut trace = StopTrace::default();
    loop {
        tokio::select! {
            recv=socket.recv(&mut buffer)=>{
                let n=recv?;if n==0{bail!("AACP connection closed");}
                if protocol::is_audio(&buffer[..n]) {
                    trace.packet();
                    if policy.active {
                        last_audio=Instant::now();shared.packets.fetch_add(1,Ordering::Relaxed);
                        if audio.push(buffer[..n].to_vec()).is_err(){queue_fault=true;error="Decoder queue overflow".into();}
                    }
                } else {
                    let mut s=shared.status.write().unwrap_or_else(|p|p.into_inner());
                    match settings::apply(&buffer[..n],&mut s.headset) {
                        Err(_)=>s.malformed_packets+=1,
                        Ok(true)=>{shared.publish_battery(&s);shared.publish_media(&s);},
                        Ok(false)=>{},
                    }
                }
            },
            Some(request)=commands.recv()=>{execute(socket,request).await?;},
            _=tick.tick()=>{
                if shared.shutdown.load(Ordering::Acquire){return Ok(());}
                audio.poll().await;
                let health=audio.health();
                let enabled=shared.enabled.load(Ordering::Acquire);
                let worn=shared.status.read().unwrap_or_else(|p|p.into_inner()).headset.wearing()!=Some(false);
                let demand=health.available&&health.demand&&worn;
                let stalled=policy.active&&last_audio.elapsed()>Duration::from_secs(3);
                let failed=policy.active&&(stalled||health.fault||queue_fault||!health.available);
                if failed&&error.is_empty(){error=if stalled{"Microphone stream stalled"}else{"Microphone backend failed"}.into();}
                match policy.decide(enabled,demand,failed) {
                    Action::Start=>{
                        recovery_due = None;
                        error.clear();queue_fault=false;
                        if let Err(e)=audio.start().await {error=e.to_string();queue_fault=true;policy.latch_fault();}
                        else if shared.enabled.load(Ordering::Acquire)&&!shared.shutdown.load(Ordering::Acquire)&&audio.health().demand {
                            trace.finish();
                            *wire_capture=true;send(socket,protocol::START).await?;policy.active=true;last_audio=Instant::now();
                            tracing::info!(event="microphone-start", "AACP START sent for recording demand");
                        } else {audio.stop().await?;}
                    },
                    Action::Stop=>{
                        if let Err(e)=audio.stop().await{error=e.to_string();}
                        send(socket,protocol::STOP).await?;*wire_capture=false;policy.active=false;
                        trace = StopTrace {sent: Some(Instant::now()), packets: 0, last_us: 0};
                        if shared.recover_after_stop && health.available && worn && !failed {
                            // ================================================================
                            // FIXME: WORKAROUND FOR ONE-EAR PLAYBACK AFTER AACP 0x58 STOP
                            // Pro 2 can go silent on either side while Linux still reports
                            // stereo. LibrePods PR #888 reports that restarting the A2DP
                            // transport restores both ears. The root cause is UNKNOWN.
                            // 800 ms is their empirical delay, NOT a protocol requirement.
                            // Compare Apple AACP and AVDTP teardown traces before replacing
                            // this with a proper fix. Do not cycle profiles or retry blindly.
                            // ================================================================
                            recovery_due = Some(Instant::now() + Duration::from_millis(800));
                        }
                        let reason=if !enabled {"disabled"} else if !worn {"not-worn"} else if failed {"fault"} else {"no-consumer"};
                        tracing::info!(event="microphone-stop", reason, "AACP STOP sent; A2DP routing left to the system");
                    },
                    Action::Wait=>{},
                }
                if trace.sent.is_some_and(|sent| sent.elapsed() >= Duration::from_secs(2)) {
                    trace.finish();
                }
                if !health.available || !worn || (enabled && demand) {
                    recovery_due = None;
                } else if recovery_due.is_some_and(|due| Instant::now() >= due) {
                    recovery_due = None;
                    audio.recover_idle_playback();
                }
                if !demand||!enabled{error.clear();}
                let mut s=shared.status.write().unwrap_or_else(|p|p.into_inner());
                s.state=if !health.available{"audio-unavailable"}else if !error.is_empty(){"fault"}else if policy.active{"recording"}else if enabled&&health.demand&&!worn{"not-worn"}else{"ready"}.into();
                s.microphone_error=if !health.available{health.error}else{error.clone()};
                s.dropped_samples=health.dropped;s.underruns=health.underruns;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::Health;
    use std::sync::Mutex;
    struct FakeSocket {
        incoming: tokio::sync::Mutex<mpsc::Receiver<Vec<u8>>>,
        outgoing: mpsc::Sender<Vec<u8>>,
    }
    impl Transport for FakeSocket {
        async fn send(&self, p: &[u8]) -> std::io::Result<usize> {
            self.outgoing
                .send(p.to_vec())
                .await
                .map_err(|_| std::io::ErrorKind::BrokenPipe)?;
            Ok(p.len())
        }
        async fn recv(&self, p: &mut [u8]) -> std::io::Result<usize> {
            let Some(message) = self.incoming.lock().await.recv().await else {
                return Ok(0);
            };
            p[..message.len()].copy_from_slice(&message);
            Ok(message.len())
        }
    }
    #[derive(Default)]
    struct FakeAudioState {
        health: Health,
        starts: usize,
        stops: usize,
        packets: usize,
        fail_start: bool,
        lose_demand: bool,
        recoveries: usize,
    }
    struct FakeAudio(Arc<Mutex<FakeAudioState>>);
    impl Capture for FakeAudio {
        fn recover_idle_playback(&mut self) {
            self.0.lock().unwrap().recoveries += 1;
        }
        async fn poll(&mut self) {}
        fn health(&self) -> Health {
            self.0.lock().unwrap().health.clone()
        }
        async fn start(&mut self) -> Result<()> {
            let mut s = self.0.lock().unwrap();
            s.starts += 1;
            if s.fail_start {
                bail!("injected startup failure");
            }
            if s.lose_demand {
                s.health.demand = false;
            }
            s.health.fault = false;
            Ok(())
        }
        fn push(&mut self, _: Vec<u8>) -> Result<()> {
            self.0.lock().unwrap().packets += 1;
            Ok(())
        }
        async fn stop(&mut self) -> Result<()> {
            self.0.lock().unwrap().stops += 1;
            Ok(())
        }
    }
    struct Harness {
        shared: Arc<Shared>,
        audio: Arc<Mutex<FakeAudioState>>,
        incoming: mpsc::Sender<Vec<u8>>,
        outgoing: mpsc::Receiver<Vec<u8>>,
        task: tokio::task::JoinHandle<Result<()>>,
    }
    impl Harness {
        fn start(available: bool, demand: bool) -> Self {
            Self::with_recovery(available, demand, false)
        }
        fn with_recovery(available: bool, demand: bool, recover: bool) -> Self {
            let shared = Arc::new(Shared::with_recovery(recover));
            shared.enabled.store(true, Ordering::Release);
            let audio = Arc::new(Mutex::new(FakeAudioState {
                health: Health {
                    available,
                    demand,
                    ..Default::default()
                },
                ..Default::default()
            }));
            let (incoming, rx) = mpsc::channel(32);
            let (tx, outgoing) = mpsc::channel(32);
            let socket = FakeSocket {
                incoming: tokio::sync::Mutex::new(rx),
                outgoing: tx,
            };
            let mut backend = FakeAudio(audio.clone());
            let s = shared.clone();
            let (guard, mut requests) = shared.connect();
            let task = tokio::spawn(async move {
                let _guard = guard;
                {
                    let mut wire_capture = false;
                    let result =
                        session_loop(&socket, &mut backend, &s, &mut requests, &mut wire_capture)
                            .await;
                    backend.stop().await?;
                    if wire_capture {
                        send(&socket, protocol::STOP).await?;
                    }
                    result
                }
            });
            Self {
                shared,
                audio,
                incoming,
                outgoing,
                task,
            }
        }
        async fn next(&mut self) -> Vec<u8> {
            timeout(Duration::from_secs(1), self.outgoing.recv())
                .await
                .expect("expected packet before deadline")
                .unwrap()
        }
        async fn quiet(&mut self) {
            assert!(
                timeout(Duration::from_millis(200), self.outgoing.recv())
                    .await
                    .is_err()
            );
        }
        async fn close(self) {
            self.shared.shutdown.store(true, Ordering::Release);
            self.task.await.unwrap().unwrap();
        }
    }
    #[tokio::test(start_paused = true)]
    async fn recovery_is_opt_in_delayed_once_and_cancelled_by_restart() {
        for enabled in [false, true] {
            let mut h = Harness::with_recovery(true, true, enabled);
            assert_eq!(h.next().await, protocol::START);
            h.audio.lock().unwrap().health.demand = false;
            assert_eq!(h.next().await, protocol::STOP);
            h.quiet().await;
            assert_eq!(h.audio.lock().unwrap().recoveries, 0);
            h.audio.lock().unwrap().health.demand = true;
            assert_eq!(h.next().await, protocol::START);
            tokio::time::advance(Duration::from_secs(1)).await;
            h.quiet().await;
            assert_eq!(h.audio.lock().unwrap().recoveries, 0);
            h.audio.lock().unwrap().health.demand = false;
            assert_eq!(h.next().await, protocol::STOP);
            for _ in 0..2 {
                tokio::time::advance(Duration::from_secs(1)).await;
                h.quiet().await;
                assert_eq!(h.audio.lock().unwrap().recoveries, usize::from(enabled));
            }
            h.close().await;
        }
    }
    #[tokio::test(start_paused = true)]
    async fn recorder_disappearing_during_decoder_start_never_starts_the_wire() {
        let mut h = Harness::start(true, true);
        h.audio.lock().unwrap().lose_demand = true;
        h.quiet().await;
        assert_eq!(h.audio.lock().unwrap().stops, 1);
        h.close().await;
    }
    #[tokio::test(start_paused = true)]
    async fn controls_work_without_audio_and_never_optimistically_update() {
        let mut h = Harness::start(false, false);
        let s = h.shared.clone();
        let request = tokio::spawn(async move {
            s.request(settings::Command::setting("noise-control", "anc").unwrap())
                .await
        });
        let packet = h.next().await;
        assert_eq!(packet, vec![4, 0, 4, 0, 9, 0, 13, 2, 0, 0, 0]);
        request.await.unwrap().unwrap();
        assert!(h.shared.snapshot().headset.settings.is_empty());
        h.incoming.send(packet).await.unwrap();
        h.quiet().await;
        assert_eq!(h.shared.snapshot().headset.settings["noise-control"], "anc");
        assert_eq!(h.shared.snapshot().state, "audio-unavailable");
        h.close().await;
    }
    #[tokio::test(start_paused = true)]
    async fn microphone_demand_disable_stall_rearm_and_backend_loss() {
        let mut h = Harness::start(true, false);
        h.quiet().await;
        h.audio.lock().unwrap().health.demand = true;
        assert_eq!(h.next().await, protocol::START);
        h.shared.enabled.store(false, Ordering::Release);
        assert_eq!(h.next().await, protocol::STOP);
        h.quiet().await;
        h.shared.enabled.store(true, Ordering::Release);
        assert_eq!(h.next().await, protocol::START);
        tokio::time::advance(Duration::from_secs(4)).await;
        assert_eq!(h.next().await, protocol::STOP);
        h.quiet().await;
        assert_eq!(h.shared.snapshot().state, "fault");
        h.audio.lock().unwrap().health.demand = false;
        h.quiet().await;
        h.audio.lock().unwrap().health.demand = true;
        assert_eq!(h.next().await, protocol::START);
        h.audio.lock().unwrap().health.available = false;
        assert_eq!(h.next().await, protocol::STOP);
        assert!(h.shared.snapshot().connected);
        h.close().await;
    }
    #[tokio::test(start_paused = true)]
    async fn removal_stops_capture_and_one_ear_reinsertion_restarts_it() {
        let mut h = Harness::start(true, true);
        assert_eq!(h.next().await, protocol::START);
        h.incoming.send(vec![4, 0, 4, 0, 6, 0, 1, 2]).await.unwrap();
        assert_eq!(h.next().await, protocol::STOP);
        h.quiet().await;
        assert_eq!(h.shared.snapshot().state, "not-worn");
        h.incoming.send(vec![4, 0, 4, 0, 6, 0, 0, 2]).await.unwrap();
        assert_eq!(h.next().await, protocol::START);
        h.close().await;
    }
    #[tokio::test(start_paused = true)]
    async fn failed_decoder_start_latches_until_demand_changes() {
        let mut h = Harness::start(true, false);
        {
            let mut a = h.audio.lock().unwrap();
            a.fail_start = true;
            a.health.demand = true;
        }
        h.quiet().await;
        h.quiet().await;
        assert_eq!(h.audio.lock().unwrap().starts, 1);
        assert_eq!(h.shared.snapshot().state, "fault");
        h.audio.lock().unwrap().health.demand = false;
        h.quiet().await;
        {
            let mut a = h.audio.lock().unwrap();
            a.fail_start = false;
            a.health.demand = true;
        }
        assert_eq!(h.next().await, protocol::START);
        h.close().await;
    }
    #[tokio::test(start_paused = true)]
    async fn disconnect_clears_observations_and_rejects_future_commands() {
        let h = Harness::start(false, false);
        h.incoming
            .send(vec![4, 0, 4, 0, 9, 0, 13, 2, 0, 0, 0])
            .await
            .unwrap();
        h.incoming.send(vec![]).await.unwrap();
        assert!(h.task.await.unwrap().is_err());
        assert!(!h.shared.snapshot().connected);
        assert!(h.shared.snapshot().headset.settings.is_empty());
        assert!(h.shared.request(settings::Command::Refresh).await.is_err());
    }
    #[tokio::test(start_paused = true)]
    async fn expired_or_cancelled_commands_are_not_sent() {
        let (tx, mut outgoing) = mpsc::channel(1);
        let (_, rx) = mpsc::channel(1);
        let socket = FakeSocket {
            incoming: tokio::sync::Mutex::new(rx),
            outgoing: tx,
        };
        let (reply, response) = tokio::sync::oneshot::channel();
        drop(response);
        execute(
            &socket,
            Request {
                command: settings::Command::Refresh,
                deadline: tokio::time::Instant::now() + Duration::from_secs(1),
                reply,
            },
        )
        .await
        .unwrap();
        let (reply, _response) = tokio::sync::oneshot::channel();
        execute(
            &socket,
            Request {
                command: settings::Command::Refresh,
                deadline: tokio::time::Instant::now(),
                reply,
            },
        )
        .await
        .unwrap();
        assert!(outgoing.try_recv().is_err());
    }
    #[tokio::test(start_paused = true)]
    async fn shutdown_stops_only_our_active_capture() {
        for active in [false, true] {
            let mut h = Harness::start(true, active);
            if active {
                assert_eq!(h.next().await, protocol::START);
            } else {
                h.quiet().await;
            }
            h.shared.shutdown.store(true, Ordering::Release);
            h.task.await.unwrap().unwrap();
            if active {
                assert_eq!(h.outgoing.recv().await.unwrap(), protocol::STOP);
            }
            assert!(h.outgoing.recv().await.is_none());
        }
    }
    #[tokio::test(start_paused = true)]
    async fn handshake_is_required_and_ordered() {
        let (incoming, rx) = mpsc::channel(4);
        let (tx, mut outgoing) = mpsc::channel(4);
        let socket = FakeSocket {
            incoming: tokio::sync::Mutex::new(rx),
            outgoing: tx,
        };
        let task = tokio::spawn(async move { handshake(&socket).await });
        assert_eq!(outgoing.recv().await.unwrap(), protocol::HANDSHAKE);
        incoming
            .send(vec![4, 0, 4, 0, 9, 0, 13, 2, 0, 0, 0])
            .await
            .unwrap();
        assert_eq!(outgoing.recv().await.unwrap(), protocol::FEATURES);
        assert_eq!(outgoing.recv().await.unwrap(), protocol::NOTIFICATIONS);
        let state = task.await.unwrap().unwrap();
        assert_eq!(state.settings["noise-control"], "anc");
    }
}
