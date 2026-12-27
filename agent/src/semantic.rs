//! Semantic debug adapter trait, mandatory TenantVM authorization guard,
//! zero-cost static sidecar metadata loader, and reference in-memory fixture.
//!
//! Key security invariant: TenantVM authorization and physical-memory
//! capability checks are enforced unconditionally here in the engine/agent
//! layer — never delegated to Studio UI, DAP clients, or MCP agents.

use atto_debug_proto::{
    ActorHeapSnapshot, AllocationProvenance, AllocationSnapshot, BorrowKind, CopyDisposition,
    DebugAuthContext, DebugCapability, MutationDiagnostic, OwnershipState, PhysicalMemoryView,
    ReclamationPlan, SemanticDebugError, StaticAllocationSite, StaticBorrowInterval,
    StaticDebugMetadata,
};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// Backend-neutral read-only semantic inspection contract implemented by each
/// runtime adapter (LLVM, Cranelift, Rust, Forge, Java, .NET, JS, Wasm).
pub trait SemanticDebugAdapter: Send + Sync {
    fn capabilities(&self) -> &[DebugCapability];

    fn inspect_actor_heap(
        &self,
        auth: &DebugAuthContext,
        actor_id: u64,
    ) -> Result<ActorHeapSnapshot, SemanticDebugError>;

    fn inspect_allocation(
        &self,
        auth: &DebugAuthContext,
        allocation_id: u64,
        include_physical: bool,
    ) -> Result<AllocationSnapshot, SemanticDebugError>;

    fn explain_mutation_rejection(
        &self,
        auth: &DebugAuthContext,
        allocation_id: u64,
        site_pc: u64,
    ) -> Result<MutationDiagnostic, SemanticDebugError>;
}

/// Wrapper enforcing mandatory TenantVM isolation and capability gates around
/// any `SemanticDebugAdapter` implementation.
pub struct GuardedSemanticAdapter<A: SemanticDebugAdapter> {
    inner: A,
}

impl<A: SemanticDebugAdapter> GuardedSemanticAdapter<A> {
    pub fn new(inner: A) -> Self {
        Self { inner }
    }

    pub fn capabilities(&self) -> &[DebugCapability] {
        self.inner.capabilities()
    }

    pub fn inspect_actor_heap(
        &self,
        auth: &DebugAuthContext,
        actor_id: u64,
    ) -> Result<ActorHeapSnapshot, SemanticDebugError> {
        let mut snapshot = match self.inner.inspect_actor_heap(auth, actor_id) {
            Ok(s) => s,
            Err(SemanticDebugError::NotFound { .. }) if auth.allowed_tenant_vm.is_some() => {
                // Never distinguish "does not exist" from "belongs to another TenantVM".
                return Err(SemanticDebugError::PermissionDenied {
                    message: "access denied by TenantVM isolation policy".into(),
                });
            }
            Err(e) => return Err(e),
        };
        auth.authorize_tenant(snapshot.tenant_vm_id.as_deref())?;
        // Defense in depth: verify every child allocation is also within tenant scope
        // and strip any physical layout unless explicitly authorized.
        for alloc in &mut snapshot.allocations {
            auth.authorize_tenant(alloc.tenant_vm_id.as_deref())?;
            if !auth.allow_raw_memory
                || !self
                    .inner
                    .capabilities()
                    .contains(&DebugCapability::PhysicalRawMemoryRead)
            {
                alloc.physical_layout = None;
            }
        }
        Ok(snapshot)
    }

    pub fn inspect_allocation(
        &self,
        auth: &DebugAuthContext,
        allocation_id: u64,
        include_physical: bool,
    ) -> Result<AllocationSnapshot, SemanticDebugError> {
        if include_physical {
            auth.authorize_physical_memory(self.inner.capabilities())?;
        }
        let mut snapshot = match self.inner.inspect_allocation(auth, allocation_id, include_physical) {
            Ok(s) => s,
            Err(SemanticDebugError::NotFound { .. }) if auth.allowed_tenant_vm.is_some() => {
                return Err(SemanticDebugError::PermissionDenied {
                    message: "access denied by TenantVM isolation policy".into(),
                });
            }
            Err(e) => return Err(e),
        };
        auth.authorize_tenant(snapshot.tenant_vm_id.as_deref())?;
        if !include_physical {
            snapshot.physical_layout = None;
        }
        Ok(snapshot)
    }

    pub fn explain_mutation_rejection(
        &self,
        auth: &DebugAuthContext,
        allocation_id: u64,
        site_pc: u64,
    ) -> Result<MutationDiagnostic, SemanticDebugError> {
        // Verify allocation tenant scope first so cross-tenant callers cannot probe PCs.
        let _ = self.inspect_allocation(auth, allocation_id, false)?;
        self.inner.explain_mutation_rejection(auth, allocation_id, site_pc)
    }

    /// Gate for any future in-place mutation entrypoint; enforces default read-only
    /// policy (`READ_ONLY_SESSION`) before checking backend capability.
    pub fn require_mutation(&self, auth: &DebugAuthContext) -> Result<(), SemanticDebugError> {
        auth.authorize_mutation(self.inner.capabilities())
    }
}

impl<A: SemanticDebugAdapter> SemanticDebugAdapter for GuardedSemanticAdapter<A> {
    fn capabilities(&self) -> &[DebugCapability] {
        GuardedSemanticAdapter::capabilities(self)
    }

    fn inspect_actor_heap(
        &self,
        auth: &DebugAuthContext,
        actor_id: u64,
    ) -> Result<ActorHeapSnapshot, SemanticDebugError> {
        GuardedSemanticAdapter::inspect_actor_heap(self, auth, actor_id)
    }

    fn inspect_allocation(
        &self,
        auth: &DebugAuthContext,
        allocation_id: u64,
        include_physical: bool,
    ) -> Result<AllocationSnapshot, SemanticDebugError> {
        GuardedSemanticAdapter::inspect_allocation(self, auth, allocation_id, include_physical)
    }

    fn explain_mutation_rejection(
        &self,
        auth: &DebugAuthContext,
        allocation_id: u64,
        site_pc: u64,
    ) -> Result<MutationDiagnostic, SemanticDebugError> {
        GuardedSemanticAdapter::explain_mutation_rejection(self, auth, allocation_id, site_pc)
    }
}

/// Indexed view of compiler-emitted `atto.debug.metadata.v1` static sidecar tables.
#[derive(Debug, Clone, Default)]
pub struct StaticMetadataIndex {
    sites: HashMap<u32, StaticAllocationSite>,
    intervals_by_site: HashMap<u32, Vec<StaticBorrowInterval>>,
}

impl StaticMetadataIndex {
    pub fn from_metadata(meta: StaticDebugMetadata) -> Result<Self, String> {
        meta.validate()?;
        let mut sites = HashMap::with_capacity(meta.allocation_sites.len());
        for s in meta.allocation_sites {
            sites.insert(s.site_id, s);
        }
        let mut intervals_by_site: HashMap<u32, Vec<StaticBorrowInterval>> = HashMap::new();
        for iv in meta.borrow_intervals {
            intervals_by_site
                .entry(iv.allocation_site_id)
                .or_default()
                .push(iv);
        }
        Ok(Self {
            sites,
            intervals_by_site,
        })
    }

    pub fn site(&self, site_id: u32) -> Option<&StaticAllocationSite> {
        self.sites.get(&site_id)
    }

    pub fn active_borrow(&self, site_id: u32, pc: u64) -> Option<&StaticBorrowInterval> {
        self.intervals_by_site
            .get(&site_id)?
            .iter()
            .find(|iv| pc >= iv.pc_start && pc <= iv.pc_end)
    }
}

/// Live allocation record fed by runtime probe hooks (`__atto_dbg_on_alloc`)
/// and joined with `StaticMetadataIndex` on read.
#[derive(Debug, Clone)]
pub struct LiveAllocationRecord {
    pub allocation_id: u64,
    pub actor_heap_id: Option<u64>,
    pub tenant_vm_id: Option<String>,
    pub static_site_id: u32,
    pub owner_actor_id: Option<u64>,
    pub owner_binding: Option<String>,
    pub exclusive_borrower: Option<String>,
    pub shared_reader_actors: Vec<u64>,
    pub logical_size_bytes: u64,
    pub typed_value: serde_json::Value,
    pub physical_layout: Option<PhysicalMemoryView>,
}

/// Live actor descriptor for reference/testing semantic inspection.
#[derive(Debug, Clone)]
pub struct LiveActorRecord {
    pub actor_id: u64,
    pub actor_type: String,
    pub tenant_vm_id: Option<String>,
}

/// Reference in-memory semantic adapter joining live probe records with
/// zero-cost static compiler metadata. Supports both native capability mode
/// (advertising `PhysicalRawMemoryRead`) and managed-runtime mode (JVM/JS/.NET).
pub struct InMemorySemanticFixture {
    capabilities: Vec<DebugCapability>,
    static_index: StaticMetadataIndex,
    actors: BTreeMap<u64, LiveActorRecord>,
    allocations: BTreeMap<u64, LiveAllocationRecord>,
}

impl InMemorySemanticFixture {
    pub fn native(static_index: StaticMetadataIndex) -> Self {
        Self {
            capabilities: vec![
                DebugCapability::CoreSemanticInspection,
                DebugCapability::TenantVmIsolation,
                DebugCapability::StaticOwnershipMetadata,
                DebugCapability::PhysicalRawMemoryRead,
            ],
            static_index,
            actors: BTreeMap::new(),
            allocations: BTreeMap::new(),
        }
    }

    pub fn managed(static_index: StaticMetadataIndex) -> Self {
        Self {
            capabilities: vec![
                DebugCapability::CoreSemanticInspection,
                DebugCapability::TenantVmIsolation,
                DebugCapability::StaticOwnershipMetadata,
            ],
            static_index,
            actors: BTreeMap::new(),
            allocations: BTreeMap::new(),
        }
    }

    pub fn insert_actor(&mut self, actor: LiveActorRecord) {
        self.actors.insert(actor.actor_id, actor);
    }

    pub fn insert_allocation(&mut self, alloc: LiveAllocationRecord) {
        self.allocations.insert(alloc.allocation_id, alloc);
    }

    pub fn into_guarded(self) -> Arc<GuardedSemanticAdapter<Self>> {
        Arc::new(GuardedSemanticAdapter::new(self))
    }

    fn materialize(&self, rec: &LiveAllocationRecord, include_physical: bool) -> AllocationSnapshot {
        let static_site = self.static_index.site(rec.static_site_id);
        let (type_name, provenance, reclamation) = match static_site {
            Some(s) => (
                s.type_name.clone(),
                AllocationProvenance {
                    source_file: s.file.clone(),
                    line: s.line,
                    column: s.col,
                    copy_kind: s.copy_disposition,
                },
                s.reclamation.clone(),
            ),
            None => (
                "unknown".into(),
                AllocationProvenance {
                    source_file: "<unknown>".into(),
                    line: 0,
                    column: 0,
                    copy_kind: CopyDisposition::OriginalAllocation,
                },
                if self
                    .capabilities
                    .contains(&DebugCapability::PhysicalRawMemoryRead)
                {
                    ReclamationPlan::SharedRefCountZero
                } else {
                    ReclamationPlan::ManagedRuntimeGc
                },
            ),
        };
        let mutation_blocked_reason = if !rec.shared_reader_actors.is_empty() {
            Some(format!(
                "shared immutably across {} reader actor(s)",
                rec.shared_reader_actors.len()
            ))
        } else {
            rec.exclusive_borrower
                .as_ref()
                .map(|b| format!("exclusively borrowed by {b}"))
        };
        AllocationSnapshot {
            allocation_id: rec.allocation_id,
            actor_heap_id: rec.actor_heap_id,
            tenant_vm_id: rec.tenant_vm_id.clone(),
            type_name,
            logical_size_bytes: rec.logical_size_bytes,
            typed_value: rec.typed_value.clone(),
            ownership: OwnershipState {
                owner_actor_id: rec.owner_actor_id,
                owner_binding: rec.owner_binding.clone(),
                exclusive_borrower: rec.exclusive_borrower.clone(),
                shared_reader_actors: rec.shared_reader_actors.clone(),
                mutation_blocked_reason,
                provenance,
                reclamation,
            },
            physical_layout: if include_physical {
                rec.physical_layout.clone()
            } else {
                None
            },
        }
    }
}

impl SemanticDebugAdapter for InMemorySemanticFixture {
    fn capabilities(&self) -> &[DebugCapability] {
        &self.capabilities
    }

    fn inspect_actor_heap(
        &self,
        auth: &DebugAuthContext,
        actor_id: u64,
    ) -> Result<ActorHeapSnapshot, SemanticDebugError> {
        let Some(actor) = self.actors.get(&actor_id) else {
            return Err(SemanticDebugError::NotFound {
                message: format!("actor {actor_id} not found"),
            });
        };
        auth.authorize_tenant(actor.tenant_vm_id.as_deref())?;
        let allocations: Vec<AllocationSnapshot> = self
            .allocations
            .values()
            .filter(|a| a.actor_heap_id == Some(actor_id))
            .map(|a| self.materialize(a, false))
            .collect();
        let total_logical_bytes = allocations.iter().map(|a| a.logical_size_bytes).sum();
        Ok(ActorHeapSnapshot {
            actor_id: actor.actor_id,
            actor_type: actor.actor_type.clone(),
            tenant_vm_id: actor.tenant_vm_id.clone(),
            live_allocation_count: allocations.len(),
            total_logical_bytes,
            allocations,
        })
    }

    fn inspect_allocation(
        &self,
        auth: &DebugAuthContext,
        allocation_id: u64,
        include_physical: bool,
    ) -> Result<AllocationSnapshot, SemanticDebugError> {
        if include_physical {
            auth.authorize_physical_memory(&self.capabilities)?;
        }
        let Some(rec) = self.allocations.get(&allocation_id) else {
            return Err(SemanticDebugError::NotFound {
                message: format!("allocation {allocation_id} not found"),
            });
        };
        auth.authorize_tenant(rec.tenant_vm_id.as_deref())?;
        Ok(self.materialize(rec, include_physical))
    }

    fn explain_mutation_rejection(
        &self,
        auth: &DebugAuthContext,
        allocation_id: u64,
        site_pc: u64,
    ) -> Result<MutationDiagnostic, SemanticDebugError> {
        let Some(rec) = self.allocations.get(&allocation_id) else {
            return Err(SemanticDebugError::NotFound {
                message: format!("allocation {allocation_id} not found"),
            });
        };
        auth.authorize_tenant(rec.tenant_vm_id.as_deref())?;
        if let Some(iv) = self.static_index.active_borrow(rec.static_site_id, site_pc) {
            return Ok(MutationDiagnostic {
                allocation_id,
                site_pc,
                mutation_allowed: false,
                reason: iv.reason.clone(),
                active_borrow_kind: Some(iv.kind),
                blocking_site_file: iv.site_file.clone(),
                blocking_site_line: iv.site_line,
            });
        }
        if !rec.shared_reader_actors.is_empty() {
            return Ok(MutationDiagnostic {
                allocation_id,
                site_pc,
                mutation_allowed: false,
                reason: format!(
                    "shared immutably across actors {:?}",
                    rec.shared_reader_actors
                ),
                active_borrow_kind: Some(BorrowKind::SharedImmutableCrossActor),
                blocking_site_file: None,
                blocking_site_line: None,
            });
        }
        Ok(MutationDiagnostic {
            allocation_id,
            site_pc,
            mutation_allowed: true,
            reason: "no active borrow or cross-actor shared view at this PC".into(),
            active_borrow_kind: None,
            blocking_site_file: None,
            blocking_site_line: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atto_debug_proto::ATTO_DEBUG_METADATA_SCHEMA;
    use serde_json::json;

    fn sample_metadata() -> StaticMetadataIndex {
        let meta = StaticDebugMetadata {
            schema: ATTO_DEBUG_METADATA_SCHEMA.into(),
            source_sha256: "abc123".into(),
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
        StaticMetadataIndex::from_metadata(meta).unwrap()
    }

    fn build_fixture(native: bool) -> Arc<GuardedSemanticAdapter<InMemorySemanticFixture>> {
        let mut fx = if native {
            InMemorySemanticFixture::native(sample_metadata())
        } else {
            InMemorySemanticFixture::managed(sample_metadata())
        };
        fx.insert_actor(LiveActorRecord {
            actor_id: 1,
            actor_type: "OrderWorker".into(),
            tenant_vm_id: Some("tenant-a".into()),
        });
        fx.insert_actor(LiveActorRecord {
            actor_id: 2,
            actor_type: "BillingWorker".into(),
            tenant_vm_id: Some("tenant-b".into()),
        });
        fx.insert_allocation(LiveAllocationRecord {
            allocation_id: 100,
            actor_heap_id: Some(1),
            tenant_vm_id: Some("tenant-a".into()),
            static_site_id: 1042,
            owner_actor_id: Some(1),
            owner_binding: Some("order_payload".into()),
            exclusive_borrower: None,
            shared_reader_actors: vec![1, 3],
            logical_size_bytes: 64,
            typed_value: json!({"order_id": "ord-9", "cents": 4200}),
            physical_layout: if native {
                Some(PhysicalMemoryView {
                    address: 0x7f00_1000,
                    alignment: 8,
                    padding_bytes: 4,
                    raw_bytes_hex: "0900000068100000".into(),
                })
            } else {
                None
            },
        });
        fx.insert_allocation(LiveAllocationRecord {
            allocation_id: 200,
            actor_heap_id: Some(2),
            tenant_vm_id: Some("tenant-b".into()),
            static_site_id: 1042,
            owner_actor_id: Some(2),
            owner_binding: Some("secret_invoice".into()),
            exclusive_borrower: None,
            shared_reader_actors: vec![],
            logical_size_bytes: 128,
            typed_value: json!({"secret": "tenant-b-only"}),
            physical_layout: None,
        });
        fx.into_guarded()
    }

    /// Conformance scenario dbg_01: actor heap + shared immutable ownership + static reclamation site.
    #[test]
    fn dbg_01_actor_heap_ownership() {
        let adapter = build_fixture(true);
        let auth = DebugAuthContext::tenant_read_only("dev-a", "tenant-a");

        let heap = adapter.inspect_actor_heap(&auth, 1).unwrap();
        assert_eq!(heap.actor_id, 1);
        assert_eq!(heap.live_allocation_count, 1);
        assert_eq!(heap.total_logical_bytes, 64);

        let snap = adapter.inspect_allocation(&auth, 100, false).unwrap();
        assert_eq!(snap.ownership.owner_actor_id, Some(1));
        assert_eq!(snap.ownership.shared_reader_actors, vec![1, 3]);
        assert_eq!(
            snap.ownership.provenance.copy_kind,
            CopyDisposition::CopyElidedByCompiler
        );
        assert_eq!(
            snap.ownership.reclamation,
            ReclamationPlan::CompilerManagedDrop {
                drop_site_file: "orders.atto".into(),
                drop_site_line: 198,
            }
        );
        assert!(snap.physical_layout.is_none());

        let diag = adapter.explain_mutation_rejection(&auth, 100, 0x401240).unwrap();
        assert!(!diag.mutation_allowed);
        assert_eq!(diag.active_borrow_kind, Some(BorrowKind::SharedRead));
        assert!(diag.reason.contains("audit_logger"));
    }

    /// Conformance scenario dbg_02 (negative receipt): TenantVM A must receive
    /// PERMISSION_DENIED on TenantVM B's allocation or nonexistent IDs without leaking existence.
    #[test]
    fn dbg_02_tenant_isolation_negative() {
        let adapter = build_fixture(true);
        let auth_a = DebugAuthContext::tenant_read_only("dev-a", "tenant-a");

        let cross_alloc = adapter.inspect_allocation(&auth_a, 200, false).unwrap_err();
        let missing_alloc = adapter.inspect_allocation(&auth_a, 9999, false).unwrap_err();
        assert_eq!(cross_alloc.code(), "PERMISSION_DENIED");
        assert_eq!(missing_alloc.code(), "PERMISSION_DENIED");
        assert_eq!(cross_alloc.message(), missing_alloc.message());

        let cross_actor = adapter.inspect_actor_heap(&auth_a, 2).unwrap_err();
        assert_eq!(cross_actor.code(), "PERMISSION_DENIED");

        let cross_diag = adapter.explain_mutation_rejection(&auth_a, 200, 0x401240).unwrap_err();
        assert_eq!(cross_diag.code(), "PERMISSION_DENIED");
    }

    /// Conformance scenario dbg_03 (negative receipt): default live-attach policy rejects mutation.
    #[test]
    fn dbg_03_readonly_policy_negative() {
        let adapter = build_fixture(true);
        let auth = DebugAuthContext::host_read_only("operator");
        let err = adapter.require_mutation(&auth).unwrap_err();
        assert_eq!(err.code(), "READ_ONLY_SESSION");
    }

    /// Conformance scenario dbg_04: native backends advertising PhysicalRawMemoryRead
    /// return valid physical layout; managed backends explicitly return UNSUPPORTED_CAPABILITY.
    #[test]
    fn dbg_04_physical_memory_capability() {
        let mut auth = DebugAuthContext::tenant_read_only("dev-a", "tenant-a");
        auth.allow_raw_memory = true;

        let native = build_fixture(true);
        assert!(native.capabilities().contains(&DebugCapability::PhysicalRawMemoryRead));
        let snap = native.inspect_allocation(&auth, 100, true).unwrap();
        let phys = snap.physical_layout.expect("native backend returns physical layout");
        assert_eq!(phys.address, 0x7f00_1000);
        assert_eq!(phys.alignment, 8);
        assert_eq!(phys.raw_bytes_hex, "0900000068100000");

        let managed = build_fixture(false);
        assert!(!managed.capabilities().contains(&DebugCapability::PhysicalRawMemoryRead));
        let err = managed.inspect_allocation(&auth, 100, true).unwrap_err();
        assert_eq!(err.code(), "UNSUPPORTED_CAPABILITY");
    }
}
