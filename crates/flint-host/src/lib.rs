//! The plugin host: provider registry, query fan-out, and the capability gate.
//!
//! This crate owns the one rule the whole product rests on: a plugin may
//! *propose* an operation, but only the host executes it, and only after the
//! gate says yes.

pub mod audit;
pub mod engine;
pub mod gate;
pub mod provider;

pub use audit::{AuditLog, AuditRecord};
pub use engine::{Engine, Scope};
pub use gate::{CapabilityGate, Denial};
pub use provider::{Provider, ProviderRegistry};
