//! Host-only, offline diagnostic analysis and synthetic local fixtures. No runtime attachment or control.
#![forbid(unsafe_code)]

mod summary;
mod guest_receipt;
mod thread_trace;

pub use summary::{summarize, Summary};

/// Check declared synthetic guest outcomes; does not certify provenance or parity.
pub fn compare_guest(reader: impl std::io::BufRead) -> Result<(), String> {
    guest_receipt::compare(reader)
}

/// Check observed flat guest-space intervals; does not establish completeness.
pub fn check_space_turns(reader: impl std::io::BufRead) -> Result<usize, String> {
    thread_trace::check(reader)
}

mod launch_plan;
pub use launch_plan::{launch_intent, LaunchIntent};

mod native_actor_events;
pub use native_actor_events::{read_actor_events, ActorEvent, ActorEventKind, ActorEvents, ActorSites, ActorState, CodeImage, FailureReason, RecordedActor};
mod actor_capture;
pub use actor_capture::{actor_capture, ActorCapture, ImageFiles};

mod event_v1;
pub use event_v1::{summarize_v1, BuildIdentity, EventSummary};

#[cfg(feature = "sqlite-store")]
mod store;
#[cfg(feature = "sqlite-store")]
pub use store::{RetentionAccounting, RetentionReceipt, Store, StoreLimits, TimelineEvent};

/// Serialized host lifecycle bookkeeping (not authorization or transport).
pub mod activation;
/// Synthetic, local, fixed-capacity diagnostic fixture.
pub mod local_activation;

mod site_correlation;
pub use site_correlation::{DeclaredSiteMap, SiteKey, SiteMatch};

#[cfg(feature = "artifact-binding")]
mod artifact_binding;
#[cfg(feature = "artifact-binding")]
pub use artifact_binding::{ByteMatchedSiteMap, IndexLookup, IndexLookupState};
