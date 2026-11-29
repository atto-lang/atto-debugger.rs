//! Single-owner, in-process diagnostic recording for synthetic host fixtures.
//! The caller is trusted Rust host code; this is not an authorization boundary.
//! No networking, guest state inspection, or cross-thread publication is provided.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind { ActorStarted, ActorStopped, MailboxPressure, SchedulerDelay }

impl Kind {
    fn bit(self) -> u8 {
        match self {
            Self::ActorStarted => 1, Self::ActorStopped => 2,
            Self::MailboxPressure => 4, Self::SchedulerDelay => 8,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mask(u8);
impl Mask {
    pub const NONE: Self = Self(0);
    pub const ALL: Self = Self(15);
    pub fn from_bits(bits: u8) -> Option<Self> {
        (bits & !Self::ALL.0 == 0).then_some(Self(bits))
    }
    fn includes(self, kind: Kind) -> bool { self.0 & kind.bit() != 0 }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Event {
    pub kind: Kind,
    pub actor: u64,
    pub incarnation: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase { Dormant, Active }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error { Unsupported, EmptyMask, AlreadyActive, GenerationExhausted }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Record { Stored, Disabled, Stale, Filtered, Full }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Status {
    pub phase: Phase,
    pub generation: u64,
    pub pending: usize,
    pub dropped: u64,
    pub loss_saturated: bool,
}

/// Fixed-capacity buffer; initialized by the host, with no allocation per record.
/// A generation is a local bookkeeping label, not a session credential.
/// Generations are unique only within this controller's lifetime.
pub struct LocalDiagnostics<const N: usize> {
    supported: bool,
    phase: Phase,
    generation: u64,
    mask: Mask,
    events: [Option<Event>; N],
    used: usize,
    dropped: u64,
    loss_saturated: bool,
}

impl<const N: usize> LocalDiagnostics<N> {
    pub const fn new(supported: bool) -> Self {
        Self {
            supported, phase: Phase::Dormant, generation: 0,
            mask: Mask::NONE, events: [None; N], used: 0,
            dropped: 0, loss_saturated: false,
        }
    }

    /// Common operation for a trusted host's startup and runtime paths.
    /// No listener is opened and no authority is granted.
    pub fn enable(&mut self, mask: Mask) -> Result<u64, Error> {
        if !self.supported { return Err(Error::Unsupported); }
        if mask == Mask::NONE { return Err(Error::EmptyMask); }
        if self.phase == Phase::Active {
            return if self.mask == mask { Ok(self.generation) } else { Err(Error::AlreadyActive) };
        }
        let generation = self.generation.checked_add(1).ok_or(Error::GenerationExhausted)?;
        self.generation = generation;
        self.mask = mask;
        self.phase = Phase::Active;
        Ok(generation)
    }

    /// Retire this local recording epoch; discard retained records.
    /// Returns final accounting so shutdown does not silently lose the loss count.
    /// No OS resources or concurrent writers exist in this reference implementation.
    pub fn disable(&mut self) -> Status {
        let previous = self.status();
        self.phase = Phase::Dormant;
        self.mask = Mask::NONE;
        self.events.fill(None);
        self.used = 0;
        self.dropped = 0;
        self.loss_saturated = false;
        previous
    }

    pub fn status(&self) -> Status {
        Status { phase: self.phase, generation: self.generation,
            pending: self.used, dropped: self.dropped, loss_saturated: self.loss_saturated }
    }

    /// Drop newest on full; never overwrite retained observations.
    pub fn record(&mut self, generation: u64, event: Event) -> Record {
        if self.phase != Phase::Active { return Record::Disabled; }
        if generation != self.generation { return Record::Stale; }
        if !self.mask.includes(event.kind) { return Record::Filtered; }
        if self.used == N {
            match self.dropped.checked_add(1) {
                Some(count) => self.dropped = count,
                None => self.loss_saturated = true,
            }
            return Record::Full;
        }
        self.events[self.used] = Some(event);
        self.used += 1;
        Record::Stored
    }

    /// Borrow only observations in the current local epoch.
    /// The exclusive mutable borrow required by disable/record prevents
    /// a retained slice from surviving an epoch change in safe Rust.
    pub fn observations(&self, generation: u64) -> Option<&[Option<Event>]> {
        (self.phase == Phase::Active && self.generation == generation)
            .then_some(&self.events[..self.used])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(actor: u64, kind: Kind) -> Event {
        Event { kind, actor, incarnation: 1 }
    }

    #[test]
    fn dormant_active_dormant_reactivation() {
        let mut d = LocalDiagnostics::<2>::new(true);
        let e = event(7, Kind::ActorStarted);
        assert_eq!(d.record(0, e), Record::Disabled);
        assert!(d.observations(0).is_none());
        let first = d.enable(Mask::ALL).unwrap();
        assert_eq!(d.enable(Mask::ALL), Ok(first));
        assert_eq!(d.record(first, e), Record::Stored);
        assert_eq!(d.observations(first), Some(&[Some(e)][..]));
        let receipt = d.disable();
        assert_eq!(receipt.pending, 1);
        assert_eq!(d.status().phase, Phase::Dormant);
        assert_eq!(d.status().pending, 0);
        assert!(d.observations(first).is_none());
        assert_eq!(d.disable().phase, Phase::Dormant);
        let second = d.enable(Mask::ALL).unwrap();
        assert_ne!(first, second);
        assert_eq!(d.record(first, e), Record::Stale);
        assert!(d.observations(first).is_none());
        assert_eq!(d.observations(second).unwrap().len(), 0);
    }

    #[test]
    fn bounded_buffer_filter_and_accounting() {
        let mut d = LocalDiagnostics::<1>::new(true);
        let mask = Mask::from_bits(1).unwrap();
        let g = d.enable(mask).unwrap();
        let e = event(1, Kind::ActorStarted);
        assert_eq!(d.enable(Mask::ALL), Err(Error::AlreadyActive));
        assert_eq!(d.record(g, event(2, Kind::ActorStopped)), Record::Filtered);
        assert_eq!(d.record(g, e), Record::Stored);
        assert_eq!(d.record(g, event(3, Kind::ActorStarted)), Record::Full);
        assert_eq!(d.record(g + 1, e), Record::Stale);
        assert_eq!(d.observations(g), Some(&[Some(e)][..]));
        assert_eq!(d.disable().dropped, 1);
        assert_eq!(d.status().dropped, 0);
    }

    #[test]
    fn zero_capacity_and_counter_saturation() {
        let mut d = LocalDiagnostics::<0>::new(true);
        let g = d.enable(Mask::ALL).unwrap();
        let e = event(1, Kind::SchedulerDelay);
        assert_eq!(d.record(g, e), Record::Full);
        assert_eq!(d.status().dropped, 1);
        d.dropped = u64::MAX - 1;
        assert_eq!(d.record(g, e), Record::Full);
        assert_eq!(d.status().dropped, u64::MAX);
        assert!(!d.status().loss_saturated);
        assert_eq!(d.record(g, e), Record::Full);
        assert!(d.disable().loss_saturated);
    }

    #[test]
    fn unsupported_invalid_mask_and_exhaustion() {
        let mut unsupported = LocalDiagnostics::<1>::new(false);
        assert_eq!(unsupported.enable(Mask::ALL), Err(Error::Unsupported));
        assert!(Mask::from_bits(16).is_none());
        let mut d = LocalDiagnostics::<1>::new(true);
        assert_eq!(d.enable(Mask::NONE), Err(Error::EmptyMask));
        d.generation = u64::MAX - 1;
        assert_eq!(d.enable(Mask::ALL), Ok(u64::MAX));
        d.disable();
        assert_eq!(d.enable(Mask::ALL), Err(Error::GenerationExhausted));
        assert_eq!(d.status().phase, Phase::Dormant);
        assert_eq!(d.status().generation, u64::MAX);
    }

    #[test]
    fn repeated_local_activation_does_not_retain_observations() {
        let mut d = LocalDiagnostics::<4>::new(true);
        for expected in 1..=10_000 {
            let g = d.enable(Mask::ALL).unwrap();
            assert_eq!(g, expected);
            assert_eq!(d.observations(g).unwrap().len(), 0);
            for actor in 0..4 {
                assert_eq!(d.record(g, event(actor, Kind::MailboxPressure)), Record::Stored);
            }
            assert_eq!(d.record(g, event(4, Kind::MailboxPressure)), Record::Full);
            let prior = d.disable();
            assert_eq!((prior.pending, prior.dropped), (4, 1));
            assert!(d.observations(g).is_none());
        }
    }
}
