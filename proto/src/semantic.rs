//! Canonical semantic debugging protocol, capability tiers, TenantVM
//! authorization context, and static compile-time sidecar metadata schema.
//!
//! Portable semantic guarantees (`CoreSemanticInspection`, `TenantVmIsolation`,
//! `StaticOwnershipMetadata`) are separated from native/linear-memory
//! capabilities (`PhysicalRawMemoryRead`) so managed runtimes (JVM, JS, .NET)
//! report capabilities honestly instead of faking raw addresses or bytes.

use serde::{Deserialize, Serialize};

/// Canonical schema identifier for compiler-emitted static debug metadata.
pub const ATTO_DEBUG_METADATA_SCHEMA: &str = "atto.debug.metadata.v1";

/// Explicitly separates portable semantic guarantees from native linear-memory
/// access so JVM / JS / managed .NET backends never fake raw memory views.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DebugCapability {
    /// P0: Mandatory across all Tier-1 backends.
    CoreSemanticInspection,
    /// P0: Mandatory across all Tier-1 backends (TenantVM boundary enforcement).
    TenantVmIsolation,
    /// P0: Static borrow/ownership/reclamation metadata emitted by compiler + atto-borrow-checker.rs.
    StaticOwnershipMetadata,
    /// P1: Native/linear-memory backends only (LLVM, Cranelift, Rust, Forge, Wasm linear).
    PhysicalRawMemoryRead,
    /// P1: Safe experimental branching via `checkpoint!` / `fork!`.
    ForkedReplaySession,
    /// P2: Explicitly unsafe, debug-build-only in-place mutation.
    UnsafeRawMemoryWrite,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InspectionScope {
    Allocation { allocation_id: u64 },
    ActorHeap { actor_id: u64 },
    SharedImmutablePool,
    TenantVm { tenant_id: String },
    HostRuntime,
}

/// Enforced on EVERY semantic debug request before any backend adapter returns
/// target state. Never delegate TenantVM authorization to frontends or MCP clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugAuthContext {
    pub principal: String,
    /// `None` = host/operator scope (can inspect trusted actors outside TenantVMs).
    /// `Some(id)` = strictly confined to actors/allocations inside that TenantVM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_tenant_vm: Option<String>,
    #[serde(default)]
    pub allow_raw_memory: bool,
    /// Always `false` under default read-only live-attach policy.
    #[serde(default)]
    pub allow_mutation: bool,
}

impl DebugAuthContext {
    /// Host/operator read-only context (no mutation, no raw memory unless opted in).
    pub fn host_read_only(principal: impl Into<String>) -> Self {
        Self {
            principal: principal.into(),
            allowed_tenant_vm: None,
            allow_raw_memory: false,
            allow_mutation: false,
        }
    }

    /// Tenant-scoped read-only context confined strictly to `tenant_id`.
    pub fn tenant_read_only(principal: impl Into<String>, tenant_id: impl Into<String>) -> Self {
        Self {
            principal: principal.into(),
            allowed_tenant_vm: Some(tenant_id.into()),
            allow_raw_memory: false,
            allow_mutation: false,
        }
    }

    /// Enforces TenantVM isolation. Returns `PermissionDenied` whenever a
    /// tenant-scoped caller attempts to access an object outside its TenantVM
    /// (including host-owned objects or objects belonging to another TenantVM).
    pub fn authorize_tenant(&self, target_tenant_vm: Option<&str>) -> Result<(), SemanticDebugError> {
        match (&self.allowed_tenant_vm, target_tenant_vm) {
            (None, _) => Ok(()),
            (Some(allowed), Some(actual)) if allowed == actual => Ok(()),
            (Some(_), _) => Err(SemanticDebugError::PermissionDenied {
                message: "access denied by TenantVM isolation policy".into(),
            }),
        }
    }

    /// Enforces capability and auth gates for raw physical memory inspection.
    pub fn authorize_physical_memory(
        &self,
        capabilities: &[DebugCapability],
    ) -> Result<(), SemanticDebugError> {
        if !capabilities.contains(&DebugCapability::PhysicalRawMemoryRead) {
            return Err(SemanticDebugError::UnsupportedCapability {
                capability: DebugCapability::PhysicalRawMemoryRead,
                message: "backend does not advertise physical_raw_memory_read".into(),
            });
        }
        if !self.allow_raw_memory {
            return Err(SemanticDebugError::PermissionDenied {
                message: "raw memory read not permitted by session auth context".into(),
            });
        }
        Ok(())
    }

    /// Enforces default read-only policy and capability gate for live mutation.
    pub fn authorize_mutation(
        &self,
        capabilities: &[DebugCapability],
    ) -> Result<(), SemanticDebugError> {
        if !self.allow_mutation {
            return Err(SemanticDebugError::ReadOnlySession {
                message: "session is read-only; live mutation is disabled".into(),
            });
        }
        if !capabilities.contains(&DebugCapability::UnsafeRawMemoryWrite) {
            return Err(SemanticDebugError::UnsupportedCapability {
                capability: DebugCapability::UnsafeRawMemoryWrite,
                message: "backend does not advertise unsafe_raw_memory_write".into(),
            });
        }
        Ok(())
    }
}

/// Structured error codes for semantic debugging operations so conformance
/// suites and frontends can distinguish policy rejections from capability gaps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SemanticDebugError {
    PermissionDenied { message: String },
    UnsupportedCapability { capability: DebugCapability, message: String },
    ReadOnlySession { message: String },
    NotFound { message: String },
    InvalidRequest { message: String },
}

impl SemanticDebugError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::PermissionDenied { .. } => "PERMISSION_DENIED",
            Self::UnsupportedCapability { .. } => "UNSUPPORTED_CAPABILITY",
            Self::ReadOnlySession { .. } => "READ_ONLY_SESSION",
            Self::NotFound { .. } => "NOT_FOUND",
            Self::InvalidRequest { .. } => "INVALID_REQUEST",
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::PermissionDenied { message }
            | Self::UnsupportedCapability { message, .. }
            | Self::ReadOnlySession { message }
            | Self::NotFound { message }
            | Self::InvalidRequest { message } => message,
        }
    }
}

impl std::fmt::Display for SemanticDebugError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for SemanticDebugError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CopyDisposition {
    OriginalAllocation,
    Moved,
    /// `copy!`
    ExplicitCopy,
    /// `copy!!`
    ExplicitDeepCopy,
    CopyElidedByCompiler,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllocationProvenance {
    pub source_file: String,
    pub line: u32,
    pub column: u32,
    pub copy_kind: CopyDisposition,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "strategy", rename_all = "snake_case")]
pub enum ReclamationPlan {
    CompilerManagedDrop { drop_site_file: String, drop_site_line: u32 },
    ArenaBulkFree { arena_id: u64 },
    SharedRefCountZero,
    /// Honest reporting for managed runtimes (JVM / .NET / JS).
    ManagedRuntimeGc,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnershipState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_actor_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_binding: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusive_borrower: Option<String>,
    #[serde(default)]
    pub shared_reader_actors: Vec<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mutation_blocked_reason: Option<String>,
    pub provenance: AllocationProvenance,
    pub reclamation: ReclamationPlan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhysicalMemoryView {
    pub address: u64,
    pub alignment: u32,
    pub padding_bytes: u32,
    pub raw_bytes_hex: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AllocationSnapshot {
    pub allocation_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_heap_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant_vm_id: Option<String>,
    pub type_name: String,
    pub logical_size_bytes: u64,
    pub typed_value: serde_json::Value,
    pub ownership: OwnershipState,
    /// Populated ONLY when backend advertises `DebugCapability::PhysicalRawMemoryRead`
    /// AND `DebugAuthContext::allow_raw_memory` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physical_layout: Option<PhysicalMemoryView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActorHeapSnapshot {
    pub actor_id: u64,
    pub actor_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant_vm_id: Option<String>,
    pub live_allocation_count: usize,
    pub total_logical_bytes: u64,
    pub allocations: Vec<AllocationSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MutationDiagnostic {
    pub allocation_id: u64,
    pub site_pc: u64,
    pub mutation_allowed: bool,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_borrow_kind: Option<BorrowKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocking_site_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocking_site_line: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BorrowKind {
    SharedRead,
    ExclusiveWrite,
    SharedImmutableCrossActor,
}

/// Compiler-emitted static ownership & reclamation sidecar metadata
/// (`atto.debug.metadata.v1`), costing 0 bytes per heap object and 0 runtime cycles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StaticDebugMetadata {
    pub schema: String,
    pub source_sha256: String,
    pub compiler_backend: String,
    #[serde(default)]
    pub allocation_sites: Vec<StaticAllocationSite>,
    #[serde(default)]
    pub borrow_intervals: Vec<StaticBorrowInterval>,
}

impl StaticDebugMetadata {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema != ATTO_DEBUG_METADATA_SCHEMA {
            return Err(format!(
                "unsupported static debug metadata schema `{}` (expected `{ATTO_DEBUG_METADATA_SCHEMA}`)",
                self.schema
            ));
        }
        if self.source_sha256.is_empty() {
            return Err("source_sha256 must not be empty".into());
        }
        if self.compiler_backend.is_empty() {
            return Err("compiler_backend must not be empty".into());
        }
        for iv in &self.borrow_intervals {
            if iv.pc_end < iv.pc_start {
                return Err(format!(
                    "borrow interval for site {} has pc_end < pc_start ({} < {})",
                    iv.allocation_site_id, iv.pc_end, iv.pc_start
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StaticAllocationSite {
    pub site_id: u32,
    pub file: String,
    pub line: u32,
    pub col: u32,
    pub type_name: String,
    pub copy_disposition: CopyDisposition,
    pub reclamation: ReclamationPlan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StaticBorrowInterval {
    pub pc_start: u64,
    pub pc_end: u64,
    pub allocation_site_id: u32,
    pub kind: BorrowKind,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_line: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_context_enforces_tenant_and_capability_boundaries() {
        let tenant_a = DebugAuthContext::tenant_read_only("alice", "tenant-a");
        assert!(tenant_a.authorize_tenant(Some("tenant-a")).is_ok());
        assert_eq!(
            tenant_a.authorize_tenant(Some("tenant-b")).unwrap_err().code(),
            "PERMISSION_DENIED"
        );
        assert_eq!(
            tenant_a.authorize_tenant(None).unwrap_err().code(),
            "PERMISSION_DENIED"
        );

        let managed_caps = [
            DebugCapability::CoreSemanticInspection,
            DebugCapability::TenantVmIsolation,
            DebugCapability::StaticOwnershipMetadata,
        ];
        assert_eq!(
            tenant_a.authorize_physical_memory(&managed_caps).unwrap_err().code(),
            "UNSUPPORTED_CAPABILITY"
        );
        assert_eq!(
            tenant_a.authorize_mutation(&managed_caps).unwrap_err().code(),
            "READ_ONLY_SESSION"
        );

        let native_caps = [
            DebugCapability::CoreSemanticInspection,
            DebugCapability::TenantVmIsolation,
            DebugCapability::StaticOwnershipMetadata,
            DebugCapability::PhysicalRawMemoryRead,
        ];
        assert_eq!(
            tenant_a.authorize_physical_memory(&native_caps).unwrap_err().code(),
            "PERMISSION_DENIED"
        );
        let mut host = DebugAuthContext::host_read_only("ops");
        host.allow_raw_memory = true;
        assert!(host.authorize_physical_memory(&native_caps).is_ok());
        assert!(host.authorize_tenant(Some("tenant-b")).is_ok());
    }

    #[test]
    fn static_metadata_validates_and_roundtrips() {
        let meta = StaticDebugMetadata {
            schema: ATTO_DEBUG_METADATA_SCHEMA.into(),
            source_sha256: "deadbeef".into(),
            compiler_backend: "atto-source.llvm".into(),
            allocation_sites: vec![StaticAllocationSite {
                site_id: 1042,
                file: "orders.atto".into(),
                line: 142,
                col: 17,
                type_name: "OrderPayload".into(),
                copy_disposition: CopyDisposition::CopyElidedByCompiler,
                reclamation: ReclamationPlan::CompilerManagedDrop {
                    drop_site_file: "orders.atto".into(),
                    drop_site_line: 198,
                },
            }],
            borrow_intervals: vec![StaticBorrowInterval {
                pc_start: 0x401200,
                pc_end: 0x4012a8,
                allocation_site_id: 1042,
                kind: BorrowKind::SharedRead,
                reason: "borrowed immutably by audit_logger at orders.atto:155".into(),
                site_file: Some("orders.atto".into()),
                site_line: Some(155),
            }],
        };
        assert!(meta.validate().is_ok());
        let encoded = serde_json::to_string(&meta).unwrap();
        let decoded: StaticDebugMetadata = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, meta);
    }
}
