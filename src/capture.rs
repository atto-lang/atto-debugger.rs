//! Host-only fixed-capacity event capture prototype. No listener, guest probes,
//! authentication, tenant/actor identity, or external writer synchronization.
//! All mutation occurs on the serialized, independently authorized host path.

use crate::activation::{Capability, Controller, Disable, Enable, Error, Generation, Phase, SessionId};
use std::sync::{Arc, atomic::{AtomicU8, Ordering}};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Event { Lifecycle = 1, Mailbox = 2, Scheduler = 4, Supervisor = 8 }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mask(u8);
impl Mask {
    pub const NONE: Self = Self(0);
    pub const ALL: Self = Self(15);
    pub const fn only(event: Event) -> Self { Self(event as u8) }
    pub const fn union(self, other: Self) -> Self { Self(self.0 | other.0) }
    pub const fn includes(self, event: Event) -> bool { self.0 & event as u8 != 0 }
}

/// A cheap advisory bitmask, NOT permission to record or read anything.
/// May remain set until the serialized host path observes deadline expiry.
/// Readers must not use this hint as a session ID, synchronization barrier,
/// or guarantee that a subsequent record will be accepted.
#[derive(Clone)]
pub struct ProbeHint(Arc<AtomicU8>);
impl ProbeHint {
    pub fn may_record(&self, event: Event) -> bool {
        self.0.load(Ordering::Relaxed) & event as u8 != 0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Recorded { Accepted, Filtered, Full, Inactive }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Stats {
    pub pending: usize,
    pub dropped: u64,
    /// True at saturation; the exact total may be larger.
    pub loss_saturated: bool,
}

struct Ring<const N: usize> {
    items: [Option<Event>; N],
    head: usize,
    len: usize,
    dropped: u64,
}
impl<const N: usize> Ring<N> {
    fn new() -> Self { Self { items: [None; N], head: 0, len: 0, dropped: 0 } }
    fn clear(&mut self) { *self = Self::new(); }
    fn push(&mut self, e: Event) -> Recorded {
        if self.len == N {
            self.dropped = self.dropped.saturating_add(1);
            return Recorded::Full;
        }
        // N > 0 here; avoid head + len overflow as well as modulo by zero.
        let remaining = N - self.head;
        let tail = if self.len >= remaining { self.len - remaining } else { self.head + self.len };
        self.items[tail] = Some(e);
        self.len += 1;
        Recorded::Accepted
    }
    fn pop(&mut self) -> Option<Event> {
        if self.len == 0 { return None; }
        let item = self.items[self.head].take();
        self.head = if self.head == N - 1 { 0 } else { self.head + 1 };
        self.len -= 1;
        item
    }
    fn stats(&self) -> Stats {
        Stats { pending: self.len, dropped: self.dropped, loss_saturated: self.dropped == u64::MAX }
    }
}

/// One host instance owns this controller and its buffer. IDs are local
/// correlation values, not credentials. The host must enforce caller identity,
/// scope, expiry and actual resource quiescence. No guest code calls this API.
/// Fixed storage is inline; choose a small N appropriate to the host budget.
pub struct Capture<const N: usize> {
    control: Controller,
    session: Option<SessionId>,
    mask: Mask,
    hint: ProbeHint,
    ring: Ring<N>,
}
impl<const N: usize> Capture<N> {
    pub fn new(capability: Capability) -> Self {
        Self { control: Controller::new(capability), session: None, mask: Mask::NONE,
               hint: ProbeHint(Arc::new(AtomicU8::new(0))), ring: Ring::new() }
    }
    pub fn probe_hint(&self) -> ProbeHint { self.hint.clone() }
    fn clear_session(&mut self) {
        self.hint.0.store(0, Ordering::Relaxed);
        self.mask = Mask::NONE;
        self.session = None;
        self.ring.clear();
    }
    fn refresh(&mut self) {
        if let Some(id) = self.session {
            if !self.control.session_is_current(id) { self.clear_session(); }
        }
    }
    fn current(&mut self, id: SessionId) -> bool {
        self.refresh();
        self.session == Some(id)
    }
    pub fn phase(&mut self) -> Phase { self.refresh(); self.control.phase() }
    pub fn begin_enable(&mut self) -> Result<Enable, Error> {
        self.refresh(); self.control.begin_enable()
    }
    pub fn startup_complete(&mut self, g: Generation) -> Result<(), Error> {
        self.control.startup_complete(g)
    }
    pub fn startup_failed(&mut self, g: Generation) -> Result<(), Error> {
        self.control.startup_failed(g)
    }
    pub fn begin_disable(&mut self) -> Disable {
        let outcome = self.control.begin_disable();
        self.clear_session();
        outcome
    }
    pub fn cleanup_complete(&mut self, g: Generation) -> Result<(), Error> {
        self.control.cleanup_complete(g)
    }
    pub fn attach_authorized(&mut self, g: Generation, ttl: Duration, mask: Mask) -> Result<SessionId, Error> {
        self.refresh();
        let id = self.control.record_authorized_session(g, ttl)?;
        self.clear_session();
        self.session = Some(id);
        self.mask = mask;
        self.hint.0.store(mask.0, Ordering::Relaxed);
        Ok(id)
    }
    pub fn detach(&mut self, id: SessionId) -> bool {
        self.refresh();
        if !self.control.detach(id) { self.refresh(); return false; }
        self.clear_session();
        true
    }
    /// Host-local synthetic event classification only. No payload or guest memory.
    /// No per-event heap allocation; refresh may clear N entries on expiry.
    pub fn record(&mut self, id: SessionId, event: Event) -> Recorded {
        if !self.current(id) { return Recorded::Inactive; }
        if !self.mask.includes(event) { return Recorded::Filtered; }
        self.ring.push(event)
    }
    pub fn pop(&mut self, id: SessionId) -> Option<Event> {
        if !self.current(id) { return None; }
        self.ring.pop()
    }
    pub fn stats(&mut self, id: SessionId) -> Option<Stats> {
        if !self.current(id) { return None; }
        Some(self.ring.stats())
    }
}
impl<const N: usize> Drop for Capture<N> {
    fn drop(&mut self) { self.hint.0.store(0, Ordering::Relaxed); }
}

#[cfg(test)]
mod tests {
    use super::*;
    const TTL: Duration = Duration::from_secs(60);
    fn start<const N: usize>(c: &mut Capture<N>) -> Generation {
        let Enable::Started(g) = c.begin_enable().unwrap() else { panic!("not a new activation") };
        c.startup_complete(g).unwrap();
        g
    }
    #[test]
    fn mask_fifo_and_loss() {
        let mut c = Capture::<2>::new(Capability::Dynamic);
        let hint = c.probe_hint();
        assert!(!hint.may_record(Event::Lifecycle));
        let g = start(&mut c);
        assert!(!hint.may_record(Event::Lifecycle));
        let mask = Mask::only(Event::Lifecycle).union(Mask::only(Event::Mailbox));
        let s = c.attach_authorized(g, TTL, mask).unwrap();
        assert!(hint.may_record(Event::Lifecycle));
        assert!(!hint.may_record(Event::Scheduler));
        assert_eq!(c.record(s, Event::Scheduler), Recorded::Filtered);
        assert_eq!(c.record(s, Event::Lifecycle), Recorded::Accepted);
        assert_eq!(c.record(s, Event::Mailbox), Recorded::Accepted);
        assert_eq!(c.record(s, Event::Lifecycle), Recorded::Full);
        assert_eq!(c.stats(s), Some(Stats { pending: 2, dropped: 1, loss_saturated: false }));
        assert_eq!(c.pop(s), Some(Event::Lifecycle));
        assert_eq!(c.record(s, Event::Lifecycle), Recorded::Accepted);
        assert_eq!(c.pop(s), Some(Event::Mailbox));
        assert_eq!(c.pop(s), Some(Event::Lifecycle));
        assert_eq!(c.pop(s), None);
    }
    #[test]
    fn detach_and_restart_clear_session_storage() {
        let mut c = Capture::<2>::new(Capability::Dynamic);
        let hint = c.probe_hint();
        let g = start(&mut c);
        let a = c.attach_authorized(g, TTL, Mask::ALL).unwrap();
        assert_eq!(c.record(a, Event::Supervisor), Recorded::Accepted);
        assert!(c.detach(a));
        assert!(!hint.may_record(Event::Supervisor));
        assert_eq!(c.pop(a), None);
        let b = c.attach_authorized(g, TTL, Mask::ALL).unwrap();
        assert_ne!(a,b);
        assert!(!c.detach(a));
        assert_eq!(c.record(a, Event::Supervisor), Recorded::Inactive);
        assert_eq!(c.pop(b), None);
        assert_eq!(c.record(b, Event::Mailbox), Recorded::Accepted);
        assert_eq!(c.begin_disable(), Disable::Started(g));
        assert!(!hint.may_record(Event::Mailbox));
        assert_eq!(c.pop(b), None);
        c.cleanup_complete(g).unwrap();
        let g2 = start(&mut c);
        let d = c.attach_authorized(g2, TTL, Mask::ALL).unwrap();
        assert_eq!(c.record(b, Event::Mailbox), Recorded::Inactive);
        assert_eq!(c.stats(d), Some(Stats { pending: 0, dropped: 0, loss_saturated: false }));
    }
    #[test]
    fn zero_capacity_and_saturated_loss() {
        let mut c = Capture::<0>::new(Capability::Dynamic);
        let g = start(&mut c);
        let s = c.attach_authorized(g, TTL, Mask::ALL).unwrap();
        assert_eq!(c.record(s, Event::Mailbox), Recorded::Full);
        assert_eq!(c.pop(s), None);
        c.ring.dropped = u64::MAX - 1;
        assert_eq!(c.record(s, Event::Mailbox), Recorded::Full);
        assert_eq!(c.record(s, Event::Mailbox), Recorded::Full);
        assert_eq!(c.stats(s), Some(Stats { pending: 0, dropped: u64::MAX, loss_saturated: true }));
    }
    #[test]
    fn drop_clears_advisory_hint() {
        let hint = {
            let mut c = Capture::<1>::new(Capability::Dynamic);
            let g = start(&mut c);
            c.attach_authorized(g, TTL, Mask::ALL).unwrap();
            let hint = c.probe_hint();
            assert!(hint.may_record(Event::Scheduler));
            hint
        };
        assert!(!hint.may_record(Event::Scheduler));
    }
    #[test]
    fn stripped_cannot_activate() {
        let mut c = Capture::<1>::new(Capability::Stripped);
        assert_eq!(c.begin_enable(), Err(Error::Unsupported));
        assert!(!c.probe_hint().may_record(Event::Mailbox));
    }
}
