//! Rules: economy-complete.md A 4.2 (items 1, 2, 3, 3a, 3b).
//! The economy event queue: sorted by time, FIFO among equal times, dispatched from the per-minute update. The
//! remove step after a handler takes whatever event is first, not the one that ran; the stock game loses the event
//! right behind every accepted state switch this way, and slot counts depend on it.

use std::collections::VecDeque;

/// Param of a company state switch (2147483648, negative as s32; economy-complete.md A 4.2 item 1).
pub const SWITCH_PARAM: i64 = 2_147_483_648;

/// One `economy_event`: when, which company, which slot (or [`SWITCH_PARAM`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub time: i64,
    pub company: u32,
    pub param: i64,
}

impl Event {
    pub fn is_switch(&self) -> bool {
        self.param == SWITCH_PARAM
    }
}

/// What [`EventQueue::schedule`] did with a new event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheduled {
    /// Inserted by time (item 2).
    Queued,
    /// Its time equals the current dispatch minute: the caller runs its handler at once, nothing is queued (3b).
    RunNow,
}

#[derive(Clone, Debug, Default)]
pub struct EventQueue {
    events: VecDeque<Event>,
    /// The head's time while a dispatch step runs (3a).
    dispatch_minute: Option<i64>,
}

impl EventQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn events(&self) -> impl Iterator<Item = &Event> {
        self.events.iter()
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Schedule an event (economy-complete.md A7): at the current dispatch minute it runs at once (3b), else it goes before the first event
    /// with a strictly greater time, so equal times keep queue order (item 2).
    pub fn schedule(&mut self, e: Event) -> Scheduled {
        if self.dispatch_minute == Some(e.time) {
            return Scheduled::RunNow;
        }
        let at = self.events.iter().position(|x| x.time > e.time).unwrap_or(self.events.len());
        self.events.insert(at, e);
        Scheduled::Queued
    }

    /// Remove the switch events of one company (A 4.12 item 1, accepted switch); the running one is included.
    pub fn remove_company_switches(&mut self, company: u32) {
        self.events.retain(|e| !(e.company == company && e.is_switch()));
    }

    /// Remove every event of one company (A8, regenerate-all).
    pub fn remove_company(&mut self, company: u32) {
        self.events.retain(|e| e.company != company);
    }

    /// Event dispatcher (economy-complete.md A6, item 3): while the head is due, run it, then remove whatever is first at that moment (3a).
    pub fn dispatch(&mut self, game_time: i64, mut handler: impl FnMut(&mut Self, Event)) {
        while let Some(head) = self.events.front().copied() {
            if head.time > game_time {
                break;
            }
            self.dispatch_minute = Some(head.time);
            handler(self, head);
            self.events.pop_front();
            self.dispatch_minute = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(time: i64, company: u32, param: i64) -> Event {
        Event { time, company, param }
    }

    /// economy-complete.md A7, A 4.2 item 2: a new event goes before the first strictly later one; equal times are FIFO.
    #[test]
    fn a4_2_sorted_insert_is_fifo() {
        let mut q = EventQueue::new();
        for (t, c) in [(10, 1), (5, 2), (10, 3), (7, 4), (5, 5)] {
            assert_eq!(q.schedule(ev(t, c, 0)), Scheduled::Queued);
        }
        let order: Vec<(i64, u32)> = q.events().map(|e| (e.time, e.company)).collect();
        assert_eq!(order, [(5, 2), (5, 5), (7, 4), (10, 1), (10, 3)]);
    }

    /// economy-complete.md A6, A 4.2 item 3: due events run head first; a handler's event due now runs in the same dispatch.
    #[test]
    fn a4_2_dispatch_runs_due_events_in_order() {
        let mut q = EventQueue::new();
        q.schedule(ev(1, 1, 0));
        q.schedule(ev(2, 2, 0));
        q.schedule(ev(9, 3, 0));
        let mut ran = vec![];
        q.dispatch(5, |q, e| {
            ran.push(e.company);
            if e.company == 1 {
                // Queued at a time later than the running one but not after game_time: runs this dispatch.
                q.schedule(ev(3, 4, 0));
            }
        });
        // Handler 1 queued (3, 4) behind (2, 2); the remove step takes the head each time, so nothing is lost here.
        assert_eq!(ran, [1, 2, 4]);
        assert_eq!(q.events().map(|e| e.company).collect::<Vec<_>>(), [3]);
    }

    /// economy-complete.md A 4.2 item 3a and its worked example: an accepted switch deletes its own event, so the
    /// remove step drops the slot event right behind it (Laredo switch 602, Garden City slot 605) without running it.
    #[test]
    fn a4_2_3a_accepted_switch_drops_the_next_event() {
        const LAREDO: u32 = 1;
        const GARDEN_CITY: u32 = 2;
        let mut q = EventQueue::new();
        q.schedule(ev(602, LAREDO, SWITCH_PARAM));
        q.schedule(ev(605, GARDEN_CITY, 0));
        q.schedule(ev(606, 3, 1));
        let mut ran = vec![];
        q.dispatch(610, |q, e| {
            ran.push((e.time, e.company));
            if e.is_switch() {
                q.remove_company_switches(e.company);
                q.schedule(ev(619, e.company, SWITCH_PARAM));
            }
        });
        // The 605 slot event was removed unrun; 606 ran; the next switch waits at 619.
        assert_eq!(ran, [(602, LAREDO), (606, 3)]);
        let left: Vec<_> = q.events().copied().collect();
        assert_eq!(left, [ev(619, LAREDO, SWITCH_PARAM)]);
    }

    /// economy-complete.md A 4.2 item 3a: a refused switch (retry at +30) removes nothing, so nothing is dropped.
    #[test]
    fn a4_2_3a_refused_switch_drops_nothing() {
        let mut q = EventQueue::new();
        q.schedule(ev(602, 1, SWITCH_PARAM));
        q.schedule(ev(605, 2, 0));
        let mut ran = vec![];
        q.dispatch(610, |q, e| {
            ran.push(e.company);
            if e.is_switch() {
                q.schedule(ev(e.time + 30, e.company, SWITCH_PARAM));
            }
        });
        // The refused switch's own retry (632) sorts behind 605, so the remove step drops the ran head only.
        assert_eq!(ran, [1, 2]);
        assert_eq!(q.events().copied().collect::<Vec<_>>(), [ev(632, 1, SWITCH_PARAM)]);
    }

    /// economy-complete.md A 4.2 item 3b: an event due at the current dispatch minute runs at once and is not queued.
    #[test]
    fn a4_2_3b_event_at_the_dispatch_minute_is_not_queued() {
        let mut q = EventQueue::new();
        q.schedule(ev(606, 1, 0));
        let mut verdict = None;
        q.dispatch(606, |q, _| verdict = Some(q.schedule(ev(606, 2, 0))));
        assert_eq!(verdict, Some(Scheduled::RunNow));
        assert!(q.is_empty());
        assert_eq!(q.schedule(ev(606, 2, 0)), Scheduled::Queued);
    }

    /// economy-complete.md A8: removing a company's events leaves the others.
    #[test]
    fn a8_remove_company_events() {
        let mut q = EventQueue::new();
        q.schedule(ev(1, 1, 0));
        q.schedule(ev(2, 1, SWITCH_PARAM));
        q.schedule(ev(3, 2, 0));
        q.remove_company_switches(1);
        assert_eq!(q.len(), 2);
        q.remove_company(1);
        assert_eq!(q.events().map(|e| e.company).collect::<Vec<_>>(), [2]);
    }
}
