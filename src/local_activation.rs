//! Single-owner synthetic host fixture. No guest hooks, transport, remote
//! operations, real authorization, or concurrent publication. Session labels
//! are bookkeeping values, not credentials.
use crate::activation::{self, Capability, Controller, Disable, Enable, Generation, Phase, SessionId};
use std::time::{Duration, Instant};
use std::sync::{Arc, atomic::{AtomicU8, Ordering}};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind { ActorStarted, ActorStopped, MailboxPressure, SchedulerDelay, SupervisorNotice }
impl Kind {
    fn bit(self) -> u8 {
        match self { Self::ActorStarted => 1, Self::ActorStopped => 2,
            Self::MailboxPressure => 4, Self::SchedulerDelay => 8, Self::SupervisorNotice => 16 }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mask(u8);
impl Mask {
    pub const NONE: Self = Self(0);
    pub const ALL: Self = Self(31);
    pub fn from_bits(bits: u8) -> Option<Self> {
        (bits & !Self::ALL.0 == 0).then_some(Self(bits))
    }
    fn includes(self, kind: Kind) -> bool { self.0 & kind.bit() != 0 }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Event { pub kind: Kind, pub actor: u64, pub incarnation: u64 }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Record { Stored, Disabled, Stale, Filtered, Full }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error { Lifecycle(activation::Error), EmptyMask, ReceiptPending }
impl From<activation::Error> for Error {
    fn from(e: activation::Error) -> Self { Self::Lifecycle(e) }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Accounting { pub retained: usize, pub dropped: u64, pub drained: u64, pub loss_saturated: bool, pub drain_saturated: bool }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Retirement { pub session: SessionId, pub accounting: Accounting }

/// Passive bounded storage. The Controller alone determines lifecycle.
struct Buffer<const N: usize> {
    events: [Option<Event>; N],
    head: usize,
    accounting: Accounting,
}
impl<const N: usize> Buffer<N> {
    fn new() -> Self {
        Self { events: [None; N], head: 0, accounting: Accounting {
            retained: 0, dropped: 0, drained: 0, loss_saturated: false, drain_saturated: false } }
    }
    fn push(&mut self, e: Event) -> Record {
        if self.accounting.retained == N {
            match self.accounting.dropped.checked_add(1) {
                Some(count) => self.accounting.dropped = count,
                None => self.accounting.loss_saturated = true,
            }
            return Record::Full;
        }
        // Capacity zero returns Full above. Avoid head+len overflow.
        let remaining = N - self.head;
        let len = self.accounting.retained;
        let tail = if len >= remaining { len - remaining } else { self.head + len };
        self.events[tail] = Some(e);
        self.accounting.retained += 1;
        Record::Stored
    }
    fn pop(&mut self) -> Option<Event> {
        if self.accounting.retained == 0 { return None; }
        let e = self.events[self.head].take();
        self.head = if self.head == N - 1 { 0 } else { self.head + 1 };
        self.accounting.retained -= 1;
        match self.accounting.drained.checked_add(1) {
            Some(count) => self.accounting.drained = count,
            None => self.accounting.drain_saturated = true,
        }
        e
    }
    fn clear(&mut self) -> Accounting {
        let prior = self.accounting;
        self.events.fill(None);
        self.head = 0;
        self.accounting = Accounting { retained: 0, dropped: 0, drained: 0, loss_saturated: false, drain_saturated: false };
        prior
    }
}

/// Advisory mask for synthetic host measurements only. It can lag expiry and
/// cannot grant admission, expose records, or establish writer quiescence.
#[derive(Clone)]
pub struct ProbeHint(Arc<AtomicU8>);
impl ProbeHint {
    pub fn may_record(&self, kind: Kind) -> bool {
        self.0.load(Ordering::Relaxed) & kind.bit() != 0
    }
}

/// The local fixture joins the lifecycle controller to a passive recording
/// buffer. Only synthetic fixture events may be supplied. Exclusive host
/// ownership serializes calls. No external resources or writers exist.
pub struct LocalFixture<const N: usize> {
    controller: Controller,
    buffer: Buffer<N>,
    scope: Option<(SessionId, Mask)>,
    retired: Option<Retirement>,
    hint: ProbeHint,
}

impl<const N: usize> LocalFixture<N> {
    pub fn new(capability: Capability) -> Self {
        Self { controller: Controller::new(capability), buffer: Buffer::new(),
            scope: None, retired: None, hint: ProbeHint(Arc::new(AtomicU8::new(0))) }
    }

    pub fn probe_hint(&self) -> ProbeHint { self.hint.clone() }

    /// Local synthetic startup; acknowledgement does not represent a listener.
    pub fn start(&mut self) -> Result<Generation, Error> {
        self.refresh_at(Instant::now());
        match self.controller.begin_enable()? {
            Enable::Started(g) => { self.controller.startup_complete(g)?; Ok(g) }
            Enable::AlreadyActive(g) => Ok(g),
        }
    }

    pub fn phase(&mut self) -> Phase {
        let now = Instant::now();
        self.refresh_at(now);
        self.controller.phase_at(now)
    }

    /// Create a synthetic fixture session, not a real diagnostic authorization.
    pub fn attach(&mut self, g: Generation, mask: Mask, ttl: Duration) -> Result<SessionId, Error> {
        self.attach_at(g, mask, ttl, Instant::now())
    }

    fn attach_at(&mut self, g: Generation, mask: Mask, ttl: Duration, now: Instant) -> Result<SessionId, Error> {
        self.refresh_at(now);
        if self.retired.is_some() { return Err(Error::ReceiptPending); }
        if mask == Mask::NONE { return Err(Error::EmptyMask); }
        let id = self.controller.record_at(g, ttl, now)?;
        self.scope = Some((id, mask));
        self.hint.0.store(mask.0, Ordering::Relaxed);
        Ok(id)
    }

    fn refresh_at(&mut self, now: Instant) {
        self.controller.phase_at(now);
        if let Some((id, _)) = self.scope {
            if !self.controller.current_at(id, now) { self.retire(); }
        }
    }

    fn retire(&mut self) {
        self.hint.0.store(0, Ordering::Relaxed);
        if let Some((session, _)) = self.scope.take() {
            // Admission refuses a new session until the previous receipt is taken.
            self.retired = Some(Retirement { session, accounting: self.buffer.clear() });
        }
    }

    pub fn record(&mut self, id: SessionId, e: Event) -> Record {
        self.record_at(id, e, Instant::now())
    }

    fn record_at(&mut self, id: SessionId, e: Event, now: Instant) -> Record {
        self.refresh_at(now);
        let Some((current, mask)) = self.scope else { return Record::Disabled; };
        if id != current { return Record::Stale; }
        if !mask.includes(e.kind) { return Record::Filtered; }
        self.buffer.push(e)
    }

    /// A borrowed FIFO view; copied observations are not revocable.
    pub fn observations(&mut self, id: SessionId) -> Option<impl Iterator<Item = &Option<Event>> + '_> {
        self.observations_at(id, Instant::now())
    }

    fn observations_at(&mut self, id: SessionId, now: Instant) -> Option<impl Iterator<Item = &Option<Event>> + '_> {
        self.refresh_at(now);
        if self.scope.map(|(s, _)| s) != Some(id) { return None; }
        let head = self.buffer.head;
        let len = self.buffer.accounting.retained;
        let first = len.min(N - head);
        Some(self.buffer.events[head..head+first].iter().chain(self.buffer.events[..len-first].iter()))
    }

    /// Host-local FIFO drain; session expiry and exact label are checked first.
    pub fn pop(&mut self, id: SessionId) -> Option<Event> {
        self.refresh_at(Instant::now());
        if self.scope.map(|(s, _)| s) != Some(id) { return None; }
        self.buffer.pop()
    }

    pub fn stats(&mut self, id: SessionId) -> Option<Accounting> {
        self.refresh_at(Instant::now());
        if self.scope.map(|(s, _)| s) != Some(id) { return None; }
        Some(self.buffer.accounting)
    }

    pub fn detach(&mut self, id: SessionId) -> bool {
        let now = Instant::now();
        self.refresh_at(now);
        let detached = self.controller.detach_at(id, now);
        self.refresh_at(now);
        detached
    }

    pub fn stop(&mut self) -> Result<(), Error> {
        self.refresh_at(Instant::now());
        match self.controller.begin_disable() {
            Disable::Started(g) => {
                self.retire();
                // Safe only because this fixture has no external resources/writers.
                self.controller.cleanup_complete(g)?;
                Ok(())
            }
            Disable::AlreadyDisabled => Ok(()),
            Disable::AlreadyStopping => Err(Error::Lifecycle(activation::Error::WrongPhase)),
        }
    }

    /// Must take the previous accounting before admitting a new session. This
    /// preserves one bounded receipt instead of silently overwriting loss counts.
    pub fn take_retirement(&mut self) -> Option<Retirement> {
        self.refresh_at(Instant::now());
        self.retired.take()
    }
}

impl<const N: usize> Drop for LocalFixture<N> {
    fn drop(&mut self) { self.hint.0.store(0, Ordering::Relaxed); }
}

#[cfg(test)]
mod tests {
    use super::*;
    const TTL: Duration = Duration::from_secs(30);
    fn e(actor: u64, kind: Kind) -> Event { Event { kind, actor, incarnation: 1 } }

    #[test]
    fn same_fixture_start_stop_restart_and_stale_record() {
        let mut f = LocalFixture::<2>::new(Capability::Dynamic);
        assert_eq!(f.phase(), Phase::Disabled);
        let g = f.start().unwrap();
        assert_eq!(f.start(), Ok(g));
        let a = f.attach(g, Mask::ALL, TTL).unwrap();
        let event = e(7, Kind::ActorStarted);
        assert_eq!(f.record(a, event), Record::Stored);
        assert_eq!(f.observations(a).unwrap().copied().collect::<Vec<_>>(), vec![Some(event)]);
        f.stop().unwrap();
        assert_eq!(f.phase(), Phase::Disabled);
        assert!(f.observations(a).is_none());
        assert_eq!(f.record(a, event), Record::Disabled);
        let next = f.start().unwrap();
        assert_ne!(g, next);
        assert_eq!(f.attach(next, Mask::ALL, TTL), Err(Error::ReceiptPending));
        assert_eq!(f.take_retirement().unwrap().accounting.retained, 1);
        let b = f.attach(next, Mask::ALL, TTL).unwrap();
        assert_ne!(a, b);
        assert_eq!(f.record(a, event), Record::Stale);
        assert!(!f.detach(a));
        assert_eq!(f.observations(b).unwrap().count(), 0);
    }

    #[test]
    fn filter_overflow_and_exact_accounting() {
        let mut f = LocalFixture::<1>::new(Capability::Dynamic);
        let g = f.start().unwrap();
        let a = f.attach(g, Mask::from_bits(1).unwrap(), TTL).unwrap();
        let event = e(1, Kind::ActorStarted);
        assert_eq!(f.record(a, e(2, Kind::ActorStopped)), Record::Filtered);
        assert_eq!(f.record(a, event), Record::Stored);
        assert_eq!(f.record(a, e(3, Kind::ActorStarted)), Record::Full);
        assert_eq!(f.observations(a).unwrap().copied().collect::<Vec<_>>(), vec![Some(event)]);
        assert!(f.detach(a));
        assert!(f.observations(a).is_none());
        assert_eq!(f.take_retirement(), Some(Retirement { session: a,
            accounting: Accounting { retained: 1, dropped: 1, drained: 0, loss_saturated: false, drain_saturated: false } }));
        assert_eq!(f.take_retirement(), None);
    }

    #[test]
    fn exact_deadline_retires_observations_and_preserves_receipt() {
        let mut f = LocalFixture::<1>::new(Capability::Dynamic);
        let g = f.start().unwrap();
        let now = Instant::now();
        let a = f.attach_at(g, Mask::ALL, TTL, now).unwrap();
        let event = e(1, Kind::ActorStarted);
        assert_eq!(f.record_at(a, event, now), Record::Stored);
        assert_eq!(f.record_at(a, event, now + TTL - Duration::from_nanos(1)), Record::Full);
        assert!(f.observations_at(a, now + TTL).is_none());
        assert_eq!(f.record_at(a, event, now + TTL), Record::Disabled);
        assert_eq!(f.attach_at(g, Mask::ALL, TTL, now + TTL), Err(Error::ReceiptPending));
        assert_eq!(f.take_retirement().unwrap().accounting.dropped, 1);
        let b = f.attach_at(g, Mask::ALL, TTL, now + TTL).unwrap();
        assert_eq!(f.record_at(a, event, now + TTL), Record::Stale);
        assert_eq!(f.observations_at(b, now + TTL).unwrap().count(), 0);
    }

    #[test]
    fn zero_capacity_and_saturation() {
        let mut f = LocalFixture::<0>::new(Capability::Dynamic);
        let g = f.start().unwrap();
        let a = f.attach(g, Mask::ALL, TTL).unwrap();
        let event = e(1, Kind::SchedulerDelay);
        assert_eq!(f.record(a, event), Record::Full);
        assert_eq!(f.buffer.accounting.dropped, 1);
        f.buffer.accounting.dropped = u64::MAX - 1;
        assert_eq!(f.record(a, event), Record::Full);
        assert!(!f.buffer.accounting.loss_saturated);
        assert_eq!(f.record(a, event), Record::Full);
        f.stop().unwrap();
        assert!(f.take_retirement().unwrap().accounting.loss_saturated);
    }

    #[test]
    fn invalid_mask_duration_and_stripped() {
        let mut f = LocalFixture::<1>::new(Capability::Stripped);
        assert_eq!(f.start(), Err(Error::Lifecycle(activation::Error::Unsupported)));
        assert!(Mask::from_bits(32).is_none());
        let mut f = LocalFixture::<1>::new(Capability::Dynamic);
        let g = f.start().unwrap();
        assert_eq!(f.attach(g, Mask::NONE, TTL), Err(Error::EmptyMask));
        assert_eq!(f.attach(g, Mask::ALL, Duration::ZERO),
            Err(Error::Lifecycle(activation::Error::InvalidDuration)));
        assert_eq!(f.phase(), Phase::Listening);
    }

    #[test]
    fn ten_thousand_cycles_on_same_fixture() {
        let mut f = LocalFixture::<4>::new(Capability::Dynamic);
        let mut last = None;
        for _ in 0..10_000 {
            let g = f.start().unwrap();
            let a = f.attach(g, Mask::ALL, TTL).unwrap();
            assert_ne!(last, Some(a));
            last = Some(a);
            assert_eq!(f.observations(a).unwrap().count(), 0);
            for actor in 0..4 {
                assert_eq!(f.record(a, e(actor, Kind::MailboxPressure)), Record::Stored);
            }
            assert_eq!(f.record(a, e(4, Kind::MailboxPressure)), Record::Full);
            f.stop().unwrap();
            let receipt = f.take_retirement().unwrap();
            assert_eq!((receipt.accounting.retained, receipt.accounting.dropped), (4, 1));
        }
    }
    #[test]
    fn fifo_wrap_and_receipt_conservation() {
        let mut f = LocalFixture::<2>::new(Capability::Dynamic);
        let g = f.start().unwrap();
        let id = f.attach(g, Mask::ALL, TTL).unwrap();
        let a = e(1, Kind::ActorStarted);
        let b = e(2, Kind::SupervisorNotice);
        let c = e(3, Kind::MailboxPressure);
        assert_eq!(f.record(id, a), Record::Stored);
        assert_eq!(f.record(id, b), Record::Stored);
        assert_eq!(f.record(id, c), Record::Full);
        assert_eq!(f.pop(id), Some(a));
        assert_eq!(f.record(id, c), Record::Stored);
        assert_eq!(f.observations(id).unwrap().copied().collect::<Vec<_>>(), vec![Some(b), Some(c)]);
        assert_eq!(f.pop(id), Some(b));
        assert_eq!(f.stats(id).unwrap().drained, 2);
        assert!(f.detach(id));
        assert_eq!(f.take_retirement().unwrap().accounting,
            Accounting { retained: 1, dropped: 1, drained: 2, loss_saturated: false, drain_saturated: false });
        assert_eq!(f.pop(id), None);
    }

    #[test]
    fn advisory_hint_is_not_authority_and_clears_on_retire_or_drop() {
        let hint = {
            let mut f = LocalFixture::<1>::new(Capability::Dynamic);
            let hint = f.probe_hint();
            let g = f.start().unwrap();
            assert!(!hint.may_record(Kind::SupervisorNotice));
            let old = f.attach(g, Mask::ALL, TTL).unwrap();
            assert!(hint.may_record(Kind::SupervisorNotice));
            assert!(f.detach(old));
            assert!(!hint.may_record(Kind::SupervisorNotice));
            f.take_retirement().unwrap();
            let current = f.attach(g, Mask::ALL, TTL).unwrap();
            assert!(hint.may_record(Kind::SupervisorNotice));
            assert_eq!(f.record(old, e(1, Kind::SupervisorNotice)), Record::Stale);
            assert_eq!(f.pop(old), None);
            assert_eq!(f.stats(current).unwrap().retained, 0);
            hint
        };
        assert!(!hint.may_record(Kind::SupervisorNotice));
    }

    #[test]
    fn drain_counter_saturates_and_is_receipted() {
        let mut f = LocalFixture::<1>::new(Capability::Dynamic);
        let g = f.start().unwrap();
        let id = f.attach(g, Mask::ALL, TTL).unwrap();
        f.buffer.accounting.drained = u64::MAX;
        let event = e(1, Kind::ActorStarted);
        assert_eq!(f.record(id, event), Record::Stored);
        assert_eq!(f.pop(id), Some(event));
        assert!(f.detach(id));
        let accounting = f.take_retirement().unwrap().accounting;
        assert_eq!(accounting.drained, u64::MAX);
        assert!(accounting.drain_saturated);
    }


    // Exercise the actual fixed storage against an independent allocating FIFO
    // oracle; allocations belong to the test harness, not the fixture path.
    #[test]
    fn exhaustive_buffer_differential() {
        fn check<const N: usize>() {
            use std::collections::VecDeque;
            for mut word in 0usize..4usize.pow(6) {
                let mut actual = Buffer::<N>::new();
                let mut expected = VecDeque::new();
                let (mut dropped, mut drained) = (0u64, 0u64);
                for _ in 0..6 {
                    let op = word % 4;
                    word /= 4;
                    match op {
                        0 | 1 => {
                            let event = e(op as u64, Kind::ActorStarted);
                            let result = if expected.len() == N {
                                dropped += 1;
                                Record::Full
                            } else {
                                expected.push_back(event);
                                Record::Stored
                            };
                            assert_eq!(actual.push(event), result);
                        }
                        2 => {
                            let next = expected.pop_front();
                            if next.is_some() { drained += 1; }
                            assert_eq!(actual.pop(), next);
                        }
                        _ => {
                            let receipt = actual.clear();
                            assert_eq!((receipt.retained, receipt.dropped, receipt.drained),
                                (expected.len(), dropped, drained));
                            assert!(!receipt.loss_saturated && !receipt.drain_saturated);
                            expected.clear();
                            dropped = 0;
                            drained = 0;
                        }
                    }
                    assert_eq!((actual.accounting.retained, actual.accounting.dropped, actual.accounting.drained),
                        (expected.len(), dropped, drained));
                    assert_eq!(actual.events.iter().filter(|slot| slot.is_some()).count(), expected.len());
                    for (offset, event) in expected.iter().enumerate() {
                        assert_eq!(actual.events[(actual.head + offset) % N], Some(*event));
                    }
                }
            }
        }
        check::<0>();
        check::<1>();
        check::<2>();
        check::<3>();
    }

}
