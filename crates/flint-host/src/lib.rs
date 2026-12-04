//! The plugin host: provider registry, query fan-out, plugin lifecycle, and the
//! capability gate.
//!
//! This crate owns the one rule the whole product rests on: a plugin may
//! *propose* an operation, but only the host executes it, and only after the
//! gate says yes.

pub mod audit;
pub mod engine;
pub mod gate;
pub mod host;
pub mod lifecycle;
pub mod manifest;
pub mod provider;
pub mod sidecar;

pub use audit::{AuditLog, AuditRecord};
pub use engine::{Engine, Scope};
pub use gate::{CapabilityGate, Denial};
pub use host::{Host, PluginChanges};
pub use lifecycle::{PluginInfo, PluginManager, PluginState};
pub use manifest::Manifest;
pub use provider::{Provider, ProviderRegistry};
pub use sidecar::{Sidecar, SidecarProvider};
