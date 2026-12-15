//! Targeted recovery of one A2DP sink. Daemon use requires explicit opt-in.
//! PipeWire's own Pulse suspend operation uses this same native Suspend command;
//! existing graph links perform renegotiation. No Start command/profile cycle.
use anyhow::{Result, anyhow, ensure};
use pipewire as pw;
use serde::Serialize;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
    time::Duration,
};

#[derive(Clone, Debug, Default)]
struct Candidate {
    id: u32,
    serial: String,
    name: String,
    address: String,
    api: String,
    class: String,
    profile: String,
    state: String,
}
impl Candidate {
    fn matches(&self, address: &str) -> bool {
        self.address.eq_ignore_ascii_case(address)
            && self.api == "bluez5"
            && self.class == "Audio/Sink"
            && self.profile == "a2dp-sink"
            && !self.serial.is_empty()
    }
}
fn select(nodes: impl Iterator<Item = Candidate>, address: &str) -> Result<Candidate> {
    let matches: Vec<_> = nodes.filter(|n| n.matches(address)).collect();
    ensure!(
        matches.len() == 1,
        "expected exactly one A2DP playback sink for {address}; found {}",
        matches.len()
    );
    let node = matches.into_iter().next().unwrap();
    ensure!(
        matches!(node.state.as_str(), "running" | "idle" | "suspended"),
        "A2DP sink is not healthy ({})",
        node.state
    );
    Ok(node)
}
#[derive(Debug, Serialize)]
pub struct Report {
    pub node_id: u32,
    pub serial: String,
    pub name: String,
    pub address: String,
    pub initial_state: String,
    /// A server roundtrip acknowledges processing, not acoustic stereo recovery.
    pub action: String,
}
struct Observed {
    // Listener must be destroyed before the proxy it observes.
    _listener: pw::node::NodeListener,
    proxy: pw::node::Node,
    info: Rc<RefCell<Candidate>>,
}
fn roundtrip(
    core: &pw::core::CoreRc,
    mainloop: &pw::main_loop::MainLoopRc,
    error: &Rc<RefCell<Option<String>>>,
) -> Result<()> {
    let completed = Rc::new(Cell::new(false));
    let flag = completed.clone();
    let ml = mainloop.clone();
    let pending = core.sync(0)?;
    let _done = core
        .add_listener_local()
        .done(move |id, seq| {
            if id == pw::core::PW_ID_CORE && seq == pending {
                flag.set(true);
                ml.quit();
            }
        })
        .register();
    let ml = mainloop.clone();
    let timer = mainloop.loop_().add_timer(move |_| ml.quit());
    timer
        .update_timer(Some(Duration::from_secs(2)), None)
        .into_result()?;
    mainloop.run();
    if let Some(e) = error.borrow().as_ref() {
        return Err(anyhow!(e.clone()));
    }
    ensure!(
        completed.get(),
        "PipeWire request timed out; recovery delivery may be uncertain"
    );
    Ok(())
}
/// Blocking operation for a dedicated worker/CLI. Inspection is the default.
/// `apply` deliberately allows a short playback interruption on exactly this sink.
pub fn inspect_or_recover(address: &str, apply: bool) -> Result<Report> {
    guarded_recovery(address, apply, || true)
}
pub(crate) fn guarded_recovery(
    address: &str,
    apply: bool,
    valid: impl Fn() -> bool,
) -> Result<Report> {
    let address = address.parse::<bluer::Address>()?.to_string();
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;
    let registry = core.get_registry_rc()?;
    let nodes = Rc::new(RefCell::new(BTreeMap::<u32, Observed>::new()));
    let error = Rc::new(RefCell::new(None));
    let failure = error.clone();
    let ml = mainloop.clone();
    let _errors = core
        .add_listener_local()
        .error(move |id, _, code, message| {
            *failure.borrow_mut() =
                Some(format!("PipeWire error on object {id}: {code}: {message}"));
            ml.quit();
        })
        .register();
    let reg = registry.clone();
    let added = nodes.clone();
    let removed = nodes.clone();
    let failure = error.clone();
    let ml = mainloop.clone();
    let _globals = registry
        .add_listener_local()
        .global(move |global| {
            if global.type_ != pw::types::ObjectType::Node {
                return;
            }
            let proxy = match reg.bind::<pw::node::Node, _>(global) {
                Ok(proxy) => proxy,
                Err(e) => {
                    *failure.borrow_mut() = Some(e.to_string());
                    ml.quit();
                    return;
                }
            };
            let info = Rc::new(RefCell::new(Candidate {
                id: global.id,
                ..Default::default()
            }));
            let updated = info.clone();
            let listener = proxy
                .add_listener_local()
                .info(move |value| {
                    let mut node = updated.borrow_mut();
                    node.state = match value.state() {
                        pw::node::NodeState::Running => "running",
                        pw::node::NodeState::Idle => "idle",
                        pw::node::NodeState::Suspended => "suspended",
                        _ => "error",
                    }
                    .into();
                    if let Some(props) = value.props() {
                        // Property events may be partial; merge the identity keys.
                        if let Some(v) = props.get("object.serial") {
                            node.serial = v.into();
                        }
                        if let Some(v) = props.get("node.name") {
                            node.name = v.into();
                        }
                        if let Some(v) = props.get("api.bluez5.address") {
                            node.address = v.into();
                        }
                        if let Some(v) = props.get("device.api") {
                            node.api = v.into();
                        }
                        if let Some(v) = props.get("media.class") {
                            node.class = v.into();
                        }
                        if let Some(v) = props.get("api.bluez5.profile") {
                            node.profile = v.into();
                        }
                    }
                })
                .register();
            added.borrow_mut().insert(
                global.id,
                Observed {
                    _listener: listener,
                    proxy,
                    info,
                },
            );
        })
        .global_remove(move |id| {
            removed.borrow_mut().remove(&id);
        })
        .register();
    roundtrip(&core, &mainloop, &error)?;
    // The first registry roundtrip queues bind requests; the second gets NodeInfo.
    roundtrip(&core, &mainloop, &error)?;
    let selected = select(
        nodes.borrow().values().map(|n| n.info.borrow().clone()),
        &address,
    )?;
    let mut report = Report {
        node_id: selected.id,
        serial: selected.serial.clone(),
        name: selected.name.clone(),
        address,
        initial_state: selected.state.clone(),
        action: "inspection-only".into(),
    };
    if apply {
        if selected.state == "suspended" {
            report.action = "already-suspended; no command sent".into();
        } else {
            {
                let all = nodes.borrow();
                let node = all
                    .get(&selected.id)
                    .ok_or_else(|| anyhow!("A2DP sink disappeared"))?;
                ensure!(
                    node.info.borrow().serial == selected.serial,
                    "A2DP sink identity changed"
                );
                ensure!(valid(), "recovery cancelled");
                // Bound proxy, not a new lookup by a recyclable numeric global ID.
                // FIXME: Post-STOP stereo workaround only. See service.rs for
                // evidence and limits. This may cause a brief playback gap.
                node.proxy
                    .send_command(&pw::spa::node::command::NodeCommand::new(
                        pw::spa::node::command::NodeCommandId::SUSPEND,
                    ));
            }
            roundtrip(&core, &mainloop, &error)?;
            let all = nodes.borrow();
            ensure!(
                all.get(&selected.id)
                    .is_some_and(|n| n.info.borrow().serial == selected.serial),
                "A2DP sink disappeared during recovery"
            );
            report.action =
                "suspend-processed; graph will renegotiate playback; acoustic recovery unverified"
                    .into();
        }
    }
    Ok(report)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn sink() -> Candidate {
        Candidate {
            id: 10,
            serial: "123".into(),
            name: "not-used-for-matching".into(),
            address: "AA:BB:CC:DD:EE:FF".into(),
            api: "bluez5".into(),
            class: "Audio/Sink".into(),
            profile: "a2dp-sink".into(),
            state: "running".into(),
        }
    }
    #[test]
    fn recovery_requires_one_healthy_exact_device_a2dp_sink() {
        let s = sink();
        assert!(select([s.clone()].into_iter(), "aa:bb:cc:dd:ee:ff").is_ok());
        assert!(select([s.clone()].into_iter(), "00:00:00:00:00:00").is_err());
        assert!(select([s.clone(), s.clone()].into_iter(), &s.address).is_err());
        for change in 0..5 {
            let mut n = s.clone();
            match change {
                0 => n.api = "alsa".into(),
                1 => n.class = "Audio/Source".into(),
                2 => n.profile = "headset-head-unit".into(),
                3 => n.serial.clear(),
                _ => n.state = "error".into(),
            }
            assert!(select([n].into_iter(), &s.address).is_err());
        }
    }
}
