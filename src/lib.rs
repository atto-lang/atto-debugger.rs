//! Host-only diagnostic analysis and lifecycle bookkeeping. No runtime attachment.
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

/// Serialized host lifecycle bookkeeping; no listener or authorization provider.
pub mod activation;

/// Fixed-capacity synthetic host event capture; no production attachment.
pub mod capture;
