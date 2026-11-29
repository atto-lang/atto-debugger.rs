//! Host-only offline diagnostic analysis and local fixture primitives. No runtime attachment or control.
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

/// Local, single-owner diagnostic recording for host fixtures.
pub mod local_activation;
