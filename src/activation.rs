//! Serialized, host-owned lifecycle bookkeeping for read-only diagnostics.
//!
//! This is NOT an authorization provider, resource manager, or transport.
//! Only a trusted host that has independently authorized the operation may
//! invoke mutating methods. IDs are local correlation values, not credentials.
//! The host must bind them to the exact instance/boot and enforce authorization,
//! scope, and deadlines at every real diagnostic operation.

use std::time::{Duration, Instant};

/// Prototype upper bound; deployment may impose a shorter authorized limit.
pub const MAX_SESSION_DURATION: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Capability { Stripped, Dynamic }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase { Disabled, Starting, Listening, Attached, Stopping }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Generation(u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SessionId { generation: Generation, serial: u64 }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Enable { Started(Generation), AlreadyActive(Generation) }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Disable { Started(Generation), AlreadyStopping, AlreadyDisabled }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error { Unsupported, WrongPhase, StaleGeneration, Exhausted, InvalidDuration, DeadlineOverflow }

#[derive(Clone, Copy, Debug)]
struct Session { id: SessionId, deadline: Instant }

#[derive(Clone, Copy, Debug)]
enum State {
    Disabled,
    Starting(Generation),
    Listening(Generation),
    Attached(Session),
    Stopping(Generation),
}

/// Own one controller per runtime instance. Serialize all calls on the host
/// control path. Do not export this type into guest code or remote handlers.
/// The exclusive borrow serializes this bookkeeping, not external I/O or probes.
pub struct Controller {
    capability: Capability,
    state: State,
    generation: u64,
    issued: u64,
}

impl Controller {
    pub fn new(capability: Capability) -> Self {
        Self { capability, state: State::Disabled, generation: 0, issued: 0 }
    }

    /// Both startup configuration and an authorized later host request use this.
    /// Only Started instructs the host to allocate/init resources.
    pub fn begin_enable(&mut self) -> Result<Enable, Error> {
        if self.capability == Capability::Stripped { return Err(Error::Unsupported); }
        match self.state {
            State::Disabled => {
                let next = self.generation.checked_add(1).ok_or(Error::Exhausted)?;
                self.generation = next;
                let g = Generation(next);
                self.state = State::Starting(g);
                Ok(Enable::Started(g))
            }
            State::Starting(g) | State::Listening(g) => Ok(Enable::AlreadyActive(g)),
            State::Attached(s) => Ok(Enable::AlreadyActive(s.id.generation)),
            State::Stopping(_) => Err(Error::WrongPhase),
        }
    }

    /// Host acknowledgement after successful initialization and policy checks.
    /// Never publish partially initialized resources based on this state alone.
    pub fn startup_complete(&mut self, generation: Generation) -> Result<(), Error> {
        match self.state {
            State::Starting(g) if g == generation => {
                self.state = State::Listening(g);
                Ok(())
            }
            State::Starting(_) => Err(Error::StaleGeneration),
            _ => Err(Error::WrongPhase),
        }
    }

    /// On startup failure, enter stopping even when only some resources exist.
    /// Host must retire any partial resources before acknowledging cleanup.
    pub fn startup_failed(&mut self, generation: Generation) -> Result<(), Error> {
        match self.state {
            State::Starting(g) if g == generation => {
                self.state = State::Stopping(g);
                Ok(())
            }
            State::Starting(_) => Err(Error::StaleGeneration),
            _ => Err(Error::WrongPhase),
        }
    }

    /// Request revocation before cleanup. This does not itself close endpoints,
    /// fence external writers, or certify that in-flight work is quiescent.
    pub fn begin_disable(&mut self) -> Disable {
        let g = match self.state {
            State::Disabled => return Disable::AlreadyDisabled,
            State::Stopping(_) => return Disable::AlreadyStopping,
            State::Starting(g) | State::Listening(g) => g,
            State::Attached(s) => s.id.generation,
        };
        self.state = State::Stopping(g);
        Disable::Started(g)
    }

    /// Trusted host acknowledgement ONLY after external resources and writers
    /// have been retired. A late or duplicate acknowledgement is rejected.
    pub fn cleanup_complete(&mut self, generation: Generation) -> Result<(), Error> {
        match self.state {
            State::Stopping(g) if g == generation => {
                self.state = State::Disabled;
                Ok(())
            }
            State::Stopping(_) => Err(Error::StaleGeneration),
            _ => Err(Error::WrongPhase),
        }
    }

    /// Record a session already authorized by the trusted host. The ID is
    /// not authentication, and this bookkeeping admits only one session.
    pub fn record_authorized_session(&mut self, generation: Generation, duration: Duration) -> Result<SessionId, Error> {
        self.record_at(generation, duration, Instant::now())
    }

    pub(crate) fn record_at(&mut self, generation: Generation, duration: Duration, now: Instant) -> Result<SessionId, Error> {
        self.expire_at(now);
        match self.state {
            State::Listening(g) if g == generation => {}
            State::Listening(_) => return Err(Error::StaleGeneration),
            _ => return Err(Error::WrongPhase),
        }
        if duration.is_zero() || duration > MAX_SESSION_DURATION {
            return Err(Error::InvalidDuration);
        }
        let deadline = now.checked_add(duration).ok_or(Error::DeadlineOverflow)?;
        let serial = self.issued.checked_add(1).ok_or(Error::Exhausted)?;
        let id = SessionId { generation, serial };
        self.issued = serial;
        self.state = State::Attached(Session { id, deadline });
        Ok(id)
    }

    /// Detach only the matching session. A delayed detach cannot retire a newer one.
    pub fn detach(&mut self, id: SessionId) -> bool {
        self.detach_at(id, Instant::now())
    }

    pub(crate) fn detach_at(&mut self, id: SessionId, now: Instant) -> bool {
        self.expire_at(now);
        match self.state {
            State::Attached(s) if s.id == id => {
                self.state = State::Listening(id.generation);
                true
            }
            _ => false,
        }
    }

    fn expire_at(&mut self, now: Instant) {
        if let State::Attached(s) = self.state {
            if now >= s.deadline { self.state = State::Listening(s.id.generation); }
        }
    }

    /// Current bookkeeping status; refresh expiry even without timer delivery.
    pub fn phase(&mut self) -> Phase { self.phase_at(Instant::now()) }

    pub(crate) fn phase_at(&mut self, now: Instant) -> Phase {
        self.expire_at(now);
        match self.state {
            State::Disabled => Phase::Disabled,
            State::Starting(_) => Phase::Starting,
            State::Listening(_) => Phase::Listening,
            State::Attached(_) => Phase::Attached,
            State::Stopping(_) => Phase::Stopping,
        }
    }

    /// A local lifecycle check, NOT a permission to read or record data.
    /// The host still checks authenticated identity, scope and resource limits.
    pub fn session_is_current(&mut self, id: SessionId) -> bool {
        self.current_at(id, Instant::now())
    }

    pub(crate) fn current_at(&mut self, id: SessionId, now: Instant) -> bool {
        self.expire_at(now);
        matches!(self.state, State::Attached(s) if s.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(c: &mut Controller) -> Generation {
        let Enable::Started(g) = c.begin_enable().unwrap() else { panic!("expected fresh start") };
        g
    }

    fn listening(c: &mut Controller) -> Generation {
        let g = start(c);
        c.startup_complete(g).unwrap();
        g
    }

    #[test]
    fn dormant_and_stripped() {
        let mut c = Controller::new(Capability::Dynamic);
        assert_eq!(c.phase(), Phase::Disabled);
        assert_eq!(c.begin_disable(), Disable::AlreadyDisabled);
        let mut s = Controller::new(Capability::Stripped);
        assert_eq!(s.begin_enable(), Err(Error::Unsupported));
        assert_eq!(s.phase(), Phase::Disabled);
    }

    #[test]
    fn repeated_enable_and_disable_do_not_duplicate_work() {
        let mut c = Controller::new(Capability::Dynamic);
        let g = start(&mut c);
        assert_eq!(c.begin_enable(), Ok(Enable::AlreadyActive(g)));
        c.startup_complete(g).unwrap();
        assert_eq!(c.begin_enable(), Ok(Enable::AlreadyActive(g)));
        assert_eq!(c.begin_disable(), Disable::Started(g));
        assert_eq!(c.begin_disable(), Disable::AlreadyStopping);
        assert_eq!(c.begin_enable(), Err(Error::WrongPhase));
        c.cleanup_complete(g).unwrap();
        assert_eq!(c.cleanup_complete(g), Err(Error::WrongPhase));
        assert_eq!(c.phase(), Phase::Disabled);
    }

    #[test]
    fn startup_failure_requires_cleanup_and_fences_old_callbacks() {
        let mut c = Controller::new(Capability::Dynamic);
        let old = start(&mut c);
        c.startup_failed(old).unwrap();
        assert_eq!(c.startup_complete(old), Err(Error::WrongPhase));
        assert_eq!(c.begin_enable(), Err(Error::WrongPhase));
        c.cleanup_complete(old).unwrap();
        let new = start(&mut c);
        assert_ne!(old, new);
        assert_eq!(c.startup_complete(old), Err(Error::StaleGeneration));
        assert_eq!(c.startup_failed(old), Err(Error::StaleGeneration));
        c.startup_complete(new).unwrap();
        assert_eq!(c.begin_disable(), Disable::Started(new));
        assert_eq!(c.cleanup_complete(old), Err(Error::StaleGeneration));
        c.cleanup_complete(new).unwrap();
    }

    #[test]
    fn cancelled_start_cannot_be_published() {
        let mut c = Controller::new(Capability::Dynamic);
        let g = start(&mut c);
        assert_eq!(c.begin_disable(), Disable::Started(g));
        assert_eq!(c.startup_complete(g), Err(Error::WrongPhase));
        assert_eq!(c.phase(), Phase::Stopping);
        c.cleanup_complete(g).unwrap();
    }

    #[test]
    fn exact_expiry_without_timer_and_stale_detach() {
        let mut c = Controller::new(Capability::Dynamic);
        let g = listening(&mut c);
        let now = Instant::now();
        let ttl = Duration::from_secs(2);
        let first = c.record_at(g, ttl, now).unwrap();
        assert!(c.current_at(first, now + ttl - Duration::from_nanos(1)));
        assert!(!c.current_at(first, now + ttl));
        assert_eq!(c.phase_at(now + ttl), Phase::Listening);
        let second = c.record_at(g, ttl, now + ttl).unwrap();
        assert_ne!(first, second);
        assert!(!c.detach_at(first, now + ttl));
        assert!(c.current_at(second, now + ttl));
        assert!(c.detach_at(second, now + ttl));
        assert!(!c.current_at(second, now + ttl));
    }

    #[test]
    fn session_revoked_on_stop_and_not_reused_on_restart() {
        let mut c = Controller::new(Capability::Dynamic);
        let g = listening(&mut c);
        let now = Instant::now();
        let id = c.record_at(g, MAX_SESSION_DURATION, now).unwrap();
        assert_eq!(c.begin_disable(), Disable::Started(g));
        assert!(!c.current_at(id, now));
        c.cleanup_complete(g).unwrap();
        let next = listening(&mut c);
        assert_eq!(c.record_at(g, MAX_SESSION_DURATION, now), Err(Error::StaleGeneration));
        let new_id = c.record_at(next, MAX_SESSION_DURATION, now).unwrap();
        assert_ne!(id, new_id);
        assert!(!c.current_at(id, now));
        assert!(c.current_at(new_id, now));
    }

    #[test]
    fn invalid_duration_and_second_session_rejected() {
        let mut c = Controller::new(Capability::Dynamic);
        let g = listening(&mut c);
        let now = Instant::now();
        assert_eq!(c.record_at(g, Duration::ZERO, now), Err(Error::InvalidDuration));
        assert_eq!(c.record_at(g, MAX_SESSION_DURATION + Duration::from_nanos(1), now), Err(Error::InvalidDuration));
        let first = c.record_at(g, MAX_SESSION_DURATION, now).unwrap();
        assert_eq!(c.record_at(g, MAX_SESSION_DURATION, now), Err(Error::WrongPhase));
        assert!(c.current_at(first, now));
    }

    #[test]
    fn counter_exhaustion_fails_closed() {
        let mut c = Controller::new(Capability::Dynamic);
        c.generation = u64::MAX;
        assert_eq!(c.begin_enable(), Err(Error::Exhausted));
        assert_eq!(c.phase(), Phase::Disabled);
        let mut c = Controller::new(Capability::Dynamic);
        let g = listening(&mut c);
        c.issued = u64::MAX;
        assert_eq!(c.record_at(g, MAX_SESSION_DURATION, Instant::now()), Err(Error::Exhausted));
        assert_eq!(c.phase(), Phase::Listening);
    }
}
