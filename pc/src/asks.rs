//! "Can I play a bit longer?" One question at a time, and after a no there is some peace.

use std::time::{Duration, Instant};

/// A question nobody answers goes away by itself, and after a no it takes this long before the next one.
pub const PATIENCE: Duration = Duration::from_secs(10 * 60);
/// With more time left than this there is nothing to ask yet.
pub const FROM_MIN: u32 = 15;

/// What the child sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    /// No parent is connected, so there is no point in asking.
    Nobody,
    Can,
    Waiting,
    Refused,
}

#[derive(Default)]
pub struct Asks {
    asked: Option<Instant>,
    refused: Option<Instant>,
}

impl Asks {
    pub fn state(&self, now: Instant, someone: bool) -> Ask {
        let runs = |t: Option<Instant>| t.is_some_and(|t| now.duration_since(t) < PATIENCE);
        match () {
            _ if runs(self.asked) => Ask::Waiting,
            _ if runs(self.refused) => Ask::Refused,
            _ if someone => Ask::Can,
            _ => Ask::Nobody,
        }
    }

    pub fn ask(&mut self, now: Instant) {
        self.asked = Some(now);
    }

    /// `false` if there was no question any more, for instance because someone else answered first.
    pub fn answer(&mut self, now: Instant, yes: bool) -> bool {
        let open = self.state(now, true) == Ask::Waiting;
        self.asked = None;
        if open {
            self.refused = (!yes).then_some(now);
        }
        open
    }

    /// Did a question just go unanswered for too long?
    pub fn gave_up(&mut self, now: Instant) -> bool {
        let over = self.asked.is_some_and(|t| now.duration_since(t) >= PATIENCE);
        if over {
            self.asked = None;
        }
        over
    }

    /// Minutes until the next question is possible after a no.
    pub fn wait_min(&self, now: Instant) -> u32 {
        let left = self.refused.map_or(Duration::ZERO, |t| PATIENCE.saturating_sub(now.duration_since(t)));
        left.as_secs().div_ceil(60) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_secs(60);

    #[test]
    fn one_question_at_a_time_and_peace_after_a_no() {
        let (mut a, t) = (Asks::default(), Instant::now());
        assert_eq!((a.state(t, false), a.state(t, true)), (Ask::Nobody, Ask::Can));
        a.ask(t);
        // Also when the last parent drops off for a moment.
        assert_eq!((a.state(t + MIN, false), a.gave_up(t + MIN)), (Ask::Waiting, false));
        assert!(a.answer(t + 2 * MIN, false));
        assert_eq!((a.state(t + 3 * MIN, true), a.wait_min(t + 3 * MIN)), (Ask::Refused, 9));
        // Another parent is too late.
        assert!(!a.answer(t + 3 * MIN, true));
        assert_eq!(a.state(t + 3 * MIN, true), Ask::Refused);
        assert_eq!(a.state(t + 12 * MIN, true), Ask::Can);
    }

    #[test]
    fn a_yes_leaves_nothing_behind_and_silence_ends_by_itself() {
        let (mut a, t) = (Asks::default(), Instant::now());
        a.ask(t);
        assert!(a.answer(t + MIN, true) && a.state(t + MIN, true) == Ask::Can);
        a.ask(t + 2 * MIN);
        assert!(!a.gave_up(t + 11 * MIN) && a.gave_up(t + 12 * MIN) && !a.gave_up(t + 13 * MIN));
        assert_eq!(a.state(t + 13 * MIN, true), Ask::Can);
    }
}
