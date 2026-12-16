//! Points for challenges: what one is worth, what hints cost, and how long to wait
//! after a wrong answer.
//!
//! A bus has only a few dozen IDs, so without the wait, guessing would beat decoding.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::data::{Campaign, Mission};

/// What an objective's first, second and third hint cost, in percent of its share of the points.
const HINT_PERCENT: [u32; 3] = [10, 20, 30];
const FIRST_WAIT: Duration = Duration::from_secs(10);
const LONGEST_WAIT: Duration = Duration::from_secs(120);

/// How a player has done in one challenge. It outlives a restart, or starting over would
/// be a way round what hints and wrong answers cost.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Sheet {
    /// Hints revealed, per objective.
    pub hints: Vec<usize>,
    /// Wrong answers until it was solved.
    pub wrong: u32,
    /// The points it brought, once it's solved.
    pub solved: Option<u32>,
}

/// By the challenge's ID.
pub type ScoreSheet = BTreeMap<String, Sheet>;

impl Sheet {
    /// What the challenge has brought, or still would.
    pub fn worth(&self, challenge: &Mission) -> u32 {
        self.solved.unwrap_or_else(|| challenge.points.saturating_sub(cost(challenge, self.hints.iter().copied())))
    }

    /// How long to wait before the next try.
    pub fn wait(&self) -> Duration {
        match self.wrong {
            0 => Duration::ZERO,
            n => FIRST_WAIT.saturating_mul(1 << (n - 1).min(10)).min(LONGEST_WAIT),
        }
    }

    /// What the next hint for objective `i` would cost.
    pub fn next_hint(&self, challenge: &Mission, i: usize) -> u32 {
        let mut then = self.clone();
        then.reveal(i);
        self.worth(challenge) - then.worth(challenge)
    }

    pub fn reveal(&mut self, i: usize) {
        if self.hints.len() <= i {
            self.hints.resize(i + 1, 0);
        }
        self.hints[i] += 1;
    }
}

/// What these hints cost together. Worked out in one go, so that rounding never adds up.
fn cost(challenge: &Mission, hints: impl Iterator<Item = usize>) -> u32 {
    let percent: u32 = hints.flat_map(|n| HINT_PERCENT.iter().take(n)).sum();
    challenge.points * percent / (100 * challenge.objectives.len().max(1) as u32)
}

/// The points so far.
pub fn total(sheet: &ScoreSheet) -> u32 {
    sheet.values().filter_map(|s| s.solved).sum()
}

/// The points there are.
pub fn most(campaign: &Campaign) -> u32 {
    campaign.challenges.iter().map(|c| c.points).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hints_cost_more_and_more_but_never_everything() {
        for c in Campaign::load().unwrap().challenges {
            let mut sheet = Sheet::default();
            assert_eq!(sheet.worth(&c), c.points);
            for i in 0..c.objectives.len() {
                let mut last = 0;
                for _ in 0..3 {
                    let (price, before) = (sheet.next_hint(&c, i), sheet.worth(&c));
                    assert!(price > last, "{}: {price} after {last}", c.id);
                    sheet.reveal(i);
                    assert_eq!(sheet.worth(&c), before - price);
                    last = price;
                }
            }
            assert_eq!(sheet.worth(&c), c.points - c.points * 60 / 100, "{}", c.id);
        }
    }

    #[test]
    fn waits_grow_to_a_limit() {
        let wait = |wrong| Sheet { wrong, ..Default::default() }.wait().as_secs();
        assert_eq!([0, 1, 2, 3, 4, 5, 6, u32::MAX].map(wait), [0, 10, 20, 40, 80, 120, 120, 120]);
    }
}
