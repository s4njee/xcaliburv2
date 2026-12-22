//! One lane per full task reservation. An AV1 run has one CPU cost shared by
//! all chunks, so a host with B slots and cost C can run floor(B/C) lanes.

use std::collections::VecDeque;
use std::fmt;
use std::num::NonZeroU16;

#[derive(Debug, Clone, Copy)]
pub(super) struct Budget {
    total: NonZeroU16,
    cost: NonZeroU16,
}

impl Budget {
    pub(super) fn new(total: NonZeroU16, cost: NonZeroU16) -> Option<Self> {
        (total >= cost).then_some(Self { total, cost })
    }

    pub(super) fn lanes(self) -> usize {
        usize::from(self.total.get() / self.cost)
    }

    pub(super) fn slots(self) -> usize {
        usize::from(self.total.get())
    }

    pub(super) fn reserved(self, tasks: usize) -> usize {
        tasks * usize::from(self.cost.get())
    }

    pub(super) fn usage(self, tasks: usize) -> impl fmt::Display {
        debug_assert!(tasks <= self.lanes());
        let slots = self.reserved(tasks);
        format!("{tasks}/{} tasks, {slots}/{} slots", self.lanes(), self.total)
    }
}

impl fmt::Display for Budget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} slots ({} concurrent tasks)", self.total, self.lanes())
    }
}

/// Seed one lane per host before giving any host a second chunk. Larger hosts
/// still get more lanes when there is work, and no lanes are created for work
/// that does not exist. Once seeded, any free lane can take the next chunk.
pub(super) fn seed_lanes(budgets: &[Budget], tasks: usize) -> Vec<usize> {
    let mut queue: VecDeque<_> = budgets.iter().map(|budget| budget.lanes()).enumerate().collect();
    let mut order = Vec::new();
    while order.len() < tasks {
        let Some((worker, remaining)) = queue.pop_front() else {
            break;
        };
        order.push(worker);
        if remaining > 1 {
            queue.push_back((worker, remaining - 1));
        }
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    fn budget(total: u16, cost: u16) -> Budget {
        Budget::new(total.try_into().unwrap(), cost.try_into().unwrap()).unwrap()
    }

    #[test]
    fn whole_reservations_only_and_round_robin_start() {
        let budgets = [budget(8, 2), budget(5, 2), budget(2, 2)];
        assert!(seed_lanes(&budgets, 0).is_empty());
        assert_eq!(seed_lanes(&budgets, 2), [0, 1]);
        assert_eq!(seed_lanes(&budgets, 100), [0, 1, 2, 0, 1, 0, 0]);
        assert_eq!(budgets[1].usage(2).to_string(), "2/2 tasks, 4/5 slots");
        assert!(Budget::new(1.try_into().unwrap(), 2.try_into().unwrap()).is_none());
    }
}
