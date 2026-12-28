#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rightward_swipe_must_cross_threshold_before_reply() {
        let mut swipe = SwipeReply::default();
        assert_eq!(swipe.update(8.0, 1.0), SwipeDecision::Pending);
        assert_eq!(swipe.update(25.0, 3.0), SwipeDecision::Claim);
        assert!(!swipe.should_reply(40.0, 4.0));
        assert!(swipe.should_reply(72.0, 4.0));
    }

    #[test]
    fn vertical_and_leftward_drags_are_rejected() {
        let mut vertical = SwipeReply::default();
        assert_eq!(vertical.update(4.0, 20.0), SwipeDecision::Deny);
        assert!(!vertical.should_reply(80.0, 2.0));
        let mut left = SwipeReply::default();
        assert_eq!(left.update(-20.0, 1.0), SwipeDecision::Deny);
        assert!(!left.should_reply(80.0, 1.0));
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SwipeDecision {
    #[default]
    Pending,
    Claim,
    Deny,
}

#[derive(Default)]
pub(super) struct SwipeReply {
    decision: SwipeDecision,
}

impl SwipeReply {
    pub(super) fn update(&mut self, x: f64, y: f64) -> SwipeDecision {
        if self.decision == SwipeDecision::Pending && x.abs().max(y.abs()) >= 12.0 {
            self.decision = if x > 0.0 && x > y.abs() * 1.5 {
                SwipeDecision::Claim
            } else {
                SwipeDecision::Deny
            };
        }
        self.decision
    }

    pub(super) fn should_reply(&self, x: f64, y: f64) -> bool {
        self.decision == SwipeDecision::Claim && x >= 64.0 && x > y.abs() * 1.5
    }
}
