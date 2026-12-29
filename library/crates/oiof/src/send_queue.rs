use crate::{Datum, Item, Kind, Samples};
use std::collections::VecDeque;

/// An event would be lost: the sender cannot keep more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Overflow;

/// What the sender of a port has yet to deliver, by the rules of its kind.
/// It gives some with [`SendQueue::take`], and nothing more until it is told
/// whether they were [`SendQueue::delivered`] or it [`SendQueue::failed`].
#[derive(Debug)]
pub struct SendQueue<Data> {
    kind: Kind,
    /// Most events, or samples, that wait.
    limit: u64,
    items: VecDeque<Item<Data>>,
    /// In `state`, the value on its way, in case it has to be sent again.
    sent: Option<Item<Data>>,
    failed_before: bool,
    /// The position of the next samples.
    next: u64,
    /// The next samples cannot depend on others: those were not delivered.
    broken: bool,
}

impl<Data: Clone> SendQueue<Data> {
    pub fn new(kind: Kind, limit: u64) -> Self {
        Self { kind, limit, items: VecDeque::new(), sent: None, failed_before: false, next: 0, broken: true }
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn push(&mut self, datum: Datum<Data>) -> Result<(), Overflow> {
        let mut item = Item { time: datum.time, data: datum.data, samples: None };
        match self.kind {
            Kind::State => self.items.clear(),
            Kind::Events if self.items.len() as u64 >= self.limit => return Err(Overflow),
            Kind::Events => {}
            Kind::Samples => {
                let (position, count, independent) = (self.next, datum.count, datum.independent);
                self.next += count;
                if self.broken && !independent {
                    return Ok(());
                }
                self.broken = false;
                item.samples = Some(Samples { position, count, independent });
            }
        }
        self.items.push_back(item);
        if self.kind == Kind::Samples {
            self.discard_the_oldest();
        }
        Ok(())
    }

    /// Some samples never came to be sent: they count, and those that follow
    /// do not depend on them.
    pub fn skip(&mut self, count: u64) {
        self.next += count;
    }

    fn discard_the_oldest(&mut self) {
        let count = |item: &Item<Data>| item.samples.map_or(0, |samples| samples.count);
        let mut waiting: u64 = self.items.iter().map(count).sum();
        let mut discarded = false;
        while waiting > self.limit && self.items.len() > 1 {
            waiting -= self.items.pop_front().as_ref().map_or(0, count);
            discarded = true;
        }
        if discarded {
            self.start_at_an_independent_one();
        }
    }

    fn start_at_an_independent_one(&mut self) {
        while self.items.front().is_some_and(|item| item.samples.is_some_and(|samples| !samples.independent)) {
            self.items.pop_front();
        }
        self.broken = self.items.is_empty();
    }

    /// The oldest ones, while `fits` says that they go in the same delivery.
    pub fn take(&mut self, mut fits: impl FnMut(&Data) -> bool) -> Vec<Item<Data>> {
        let mut taken = Vec::new();
        while self.items.front().is_some_and(|item| fits(&item.data)) {
            taken.extend(self.items.pop_front());
        }
        if self.kind == Kind::State {
            self.sent = taken.last().cloned();
        }
        taken
    }

    /// What was given last was delivered.
    pub fn delivered(&mut self) {
        self.sent = None;
        self.failed_before = false;
    }

    /// What was given last was not delivered: whether it can go on.
    pub fn failed(&mut self) -> bool {
        match self.kind {
            Kind::Events => false,
            Kind::Samples => {
                self.start_at_an_independent_one();
                true
            }
            Kind::State => {
                let sent = self.sent.take();
                if std::mem::replace(&mut self.failed_before, true) {
                    return false;
                }
                if self.items.is_empty() {
                    self.items.extend(sent);
                }
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(items: &[Item<u32>]) -> Vec<u32> {
        items.iter().map(|item| item.data).collect()
    }

    fn samples(waiting: &mut SendQueue<u32>, value: u32, independent: bool) {
        waiting.push(Datum::samples(0, value, 10, independent)).unwrap();
    }

    fn positions(items: &[Item<u32>]) -> Vec<u64> {
        items.iter().map(|item| item.samples.unwrap().position).collect()
    }

    #[test]
    fn of_a_state_only_the_last_value_waits() {
        let mut waiting = SendQueue::new(Kind::State, 0);
        for value in 1..=3 {
            waiting.push(Datum::new(0, value)).unwrap();
        }
        assert_eq!(values(&waiting.take(|_| true)), [3]);
    }

    #[test]
    fn a_state_that_fails_is_sent_again_once() {
        let mut waiting = SendQueue::new(Kind::State, 0);
        waiting.push(Datum::new(0, 1)).unwrap();
        waiting.take(|_| true);
        assert!(waiting.failed());
        assert_eq!(values(&waiting.take(|_| true)), [1]);
        assert!(!waiting.failed());
    }

    #[test]
    fn a_state_that_fails_gives_way_to_a_newer_one() {
        let mut waiting = SendQueue::new(Kind::State, 0);
        waiting.push(Datum::new(0, 1)).unwrap();
        waiting.take(|_| true);
        waiting.push(Datum::new(0, 2)).unwrap();
        assert!(waiting.failed());
        assert_eq!(values(&waiting.take(|_| true)), [2]);
        waiting.delivered();
        waiting.push(Datum::new(0, 3)).unwrap();
        waiting.take(|_| true);
        assert!(waiting.failed(), "one that was delivered starts the count again");
    }

    #[test]
    fn events_wait_all_and_are_never_lost_in_silence() {
        let mut waiting = SendQueue::new(Kind::Events, 3);
        for value in 1..=3 {
            waiting.push(Datum::new(0, value)).unwrap();
        }
        assert_eq!(waiting.push(Datum::new(0, 4)), Err(Overflow));
        let mut room = 2;
        let some = waiting.take(|_| {
            room -= 1;
            room >= 0
        });
        assert_eq!(values(&some), [1, 2]);
        assert_eq!(values(&waiting.take(|_| true)), [3]);
        assert!(!waiting.failed());
    }

    #[test]
    fn of_the_samples_the_oldest_are_discarded_and_counted() {
        let mut waiting = SendQueue::new(Kind::Samples, 20);
        for value in 0..5 {
            samples(&mut waiting, value, true);
        }
        let items = waiting.take(|_| true);
        assert_eq!((values(&items), positions(&items)), (vec![3, 4], vec![30, 40]));
    }

    #[test]
    fn after_a_gap_comes_one_that_is_independent() {
        let mut waiting = SendQueue::new(Kind::Samples, 20);
        samples(&mut waiting, 0, true);
        for value in 1..4 {
            samples(&mut waiting, value, false);
        }
        assert!(waiting.is_empty(), "those left depended on the ones discarded");
        samples(&mut waiting, 4, false);
        assert!(waiting.is_empty());
        samples(&mut waiting, 5, true);
        assert_eq!(positions(&waiting.take(|_| true)), [50]);
    }

    #[test]
    fn samples_that_fail_are_a_gap() {
        let mut waiting = SendQueue::new(Kind::Samples, 100);
        samples(&mut waiting, 0, true);
        waiting.take(|_| true);
        samples(&mut waiting, 1, false);
        assert!(waiting.failed());
        assert!(waiting.is_empty());
        samples(&mut waiting, 2, true);
        assert_eq!(positions(&waiting.take(|_| true)), [20]);
    }
}
