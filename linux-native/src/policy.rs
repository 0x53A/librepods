//! Capture decisions only. No routing, card profile, or media-player control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Start,
    Stop,
    Wait,
}
#[derive(Default)]
pub struct Policy {
    pub active: bool,
    faulted: bool,
}
impl Policy {
    pub fn latch_fault(&mut self) {
        self.faulted = true;
    }
    pub fn decide(&mut self, enabled: bool, demand: bool, failed: bool) -> Action {
        // Latch faults until the consumer closes or the user disables capture.
        // This avoids repeating START/STOP indefinitely during an active call.
        if !demand || !enabled {
            self.faulted = false;
        } else if failed {
            self.faulted = true;
        }
        let wanted = enabled && demand && !self.faulted;
        match (self.active, wanted) {
            (false, true) => Action::Start,
            (true, false) => Action::Stop,
            _ => Action::Wait,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stalled_capture_does_not_restart_under_a_live_recorder() {
        let mut p = Policy::default();
        assert_eq!(p.decide(true, true, false), Action::Start);
        p.active = true;
        assert_eq!(p.decide(true, true, true), Action::Stop);
        p.active = false;
        assert_eq!(p.decide(true, true, false), Action::Wait);
        assert_eq!(p.decide(true, false, false), Action::Wait);
        assert_eq!(p.decide(true, true, false), Action::Start);
    }
    #[test]
    fn simultaneous_failure_and_removal_rearm_on_the_next_demand() {
        let mut p = Policy {
            active: true,
            ..Default::default()
        };
        assert_eq!(p.decide(true, false, true), Action::Stop);
        p.active = false;
        assert_eq!(p.decide(true, true, false), Action::Start);
    }
    #[test]
    fn demand_and_user_enable_are_both_required() {
        let mut p = Policy::default();
        assert_eq!(p.decide(false, true, false), Action::Wait);
        assert_eq!(p.decide(true, false, false), Action::Wait);
        p.active = true;
        assert_eq!(p.decide(false, true, false), Action::Stop);
    }
}
