//! The plugin host: provider registry, query fan-out, plugin lifecycle, and the
//! capability gate.
//!
//! This crate owns the one rule the whole product rests on: a plugin may
//! *propose* an operation, but only the host executes it, and only after the
//! gate says yes.

pub mod audit;
pub mod blob;
pub mod clipwatch;
pub mod confirm;
pub mod dispatch;
pub mod engine;
pub mod executor;
pub mod frecency_store;
pub mod gate;
pub mod host;
pub mod kv;
pub mod lifecycle;
pub mod manifest;
pub mod package;
pub mod plan;
pub mod provider;
pub mod quarantine;
pub mod query_worker;
pub mod registry;
pub mod registry_client;
pub mod safety;
pub mod self_update;
pub mod sha256;
pub mod sidecar;
pub mod update;
pub mod update_envelope;

pub use audit::{AuditLog, AuditRecord};
pub use confirm::{CONFIRM_TIMEOUT, ConfirmationRequest, Confirmer};
pub use engine::{Engine, Scope};
pub use executor::{ExecuteError, Executor, Journal, Outcome, UndoOutcome};
pub use frecency_store::FrecencyStore;
pub use gate::{CapabilityGate, Denial};
pub use host::{Host, PluginChanges};
pub use lifecycle::{PluginInfo, PluginManager, PluginState};
pub use manifest::Manifest;
pub use plan::{Operation, Plan, PlanError, Step};
pub use provider::{Provider, ProviderRegistry};
pub use quarantine::{Quarantine, Quarantined};
pub use query_worker::{QueryOutcome, QueryWorker};
pub use safety::{PathGuard, Refusal};
pub use sidecar::{Sidecar, SidecarProvider};
