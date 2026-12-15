//! Main-loop graph observations; never accessed by the realtime callback.
use std::collections::HashMap;
#[derive(Default)]
pub(crate) struct Demand {
    pub node: Option<u32>,
    pub streaming: bool,
    links: HashMap<u32, (u32, bool)>,
}
impl Demand {
    pub fn link(&mut self, id: u32, output: u32, active: bool) {
        self.links.insert(id, (output, active));
    }
    pub fn remove(&mut self, id: u32) {
        self.links.remove(&id);
    }
    pub fn active(&self) -> bool {
        self.streaming
            && self
                .links
                .values()
                .any(|&(output, active)| active && self.node == Some(output))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn playback_driver_and_last_recorder_disconnect_do_not_keep_capture_alive() {
        let mut d = Demand {
            node: Some(10),
            streaming: true,
            ..Default::default()
        };
        d.link(20, 99, true); // unrelated playback remains active throughout
        assert!(!d.active());
        d.link(21, 10, false); // negotiating / paused recorder
        assert!(!d.active());
        d.link(21, 10, true);
        d.link(22, 10, true); // a second recorder
        assert!(d.active());
        d.remove(21);
        assert!(d.active());
        d.link(22, 10, false); // corked, but link still present
        assert!(!d.active());
        d.link(22, 10, true);
        assert!(d.active());
        d.remove(22);
        assert!(!d.active());
    }
    #[test]
    fn enumeration_can_precede_stream_binding() {
        let mut d = Demand::default();
        d.link(21, 10, true);
        assert!(!d.active());
        d.node = Some(10);
        d.streaming = true;
        assert!(d.active());
        d.streaming = false;
        assert!(!d.active());
    }
}
