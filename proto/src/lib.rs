//! Atto Debug Protocol (ADP).
//!
//! Shared by the in-process runtime agent and every debugger front end (CLI,
//! web console, MCP server). Nothing in this crate executes guest code: probe
//! programs are bounded, verified, read-only expressions over the fields a
//! compiler-emitted probe site declares.
#![forbid(unsafe_code)]

pub mod cohort;
pub mod program;
pub mod semantic;
pub mod site;
pub mod wire;

pub use cohort::{Cohort, RequestCtx};
pub use program::{Compiled, Env, Program, Template, Tier, Value};
pub use semantic::*;
pub use site::{FieldDecl, FieldTy, SiteDecl, SiteKind, SiteSelector};
pub use wire::*;

/// Protocol version. Bump on any incompatible wire change.
pub const ADP_VERSION: u32 = 1;
