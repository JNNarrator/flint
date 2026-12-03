use std::collections::HashSet;

use flint_protocol::{Capability, Risk};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Denial {
    #[error("plugin did not declare capability {0:?}")]
    Undeclared(Capability),
    #[error("capability {0:?} requires explicit user confirmation")]
    NeedsConfirmation(Capability),
    #[error("host is in safe mode; all privileged operations are suspended")]
    SafeMode,
}

/// The single choke point for privileged operations.
///
/// The gate does not execute anything itself — it answers "may this run?".
/// Execution lives in the capability implementations so that the decision can
/// be audited independently of the effect.
#[derive(Debug, Default)]
pub struct CapabilityGate {
    granted: HashSet<Capability>,
    safe_mode: bool,
}

impl CapabilityGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// The panic switch from the design doc: one toggle that suspends every
    /// privileged operation while leaving search working.
    pub fn set_safe_mode(&mut self, enabled: bool) {
        self.safe_mode = enabled;
    }

    pub fn safe_mode(&self) -> bool {
        self.safe_mode
    }

    pub fn grant(&mut self, capability: Capability) {
        self.granted.insert(capability);
    }

    pub fn revoke(&mut self, capability: Capability) -> bool {
        self.granted.remove(&capability)
    }

    pub fn is_granted(&self, capability: Capability) -> bool {
        self.granted.contains(&capability)
    }

    /// `confirmed` is whether the user approved *this specific* execution.
    /// High and critical risk capabilities never pass on a standing grant
    /// alone; that is the whole point of the Plan -> Preview -> Confirm loop.
    pub fn check(&self, capability: Capability, confirmed: bool) -> Result<(), Denial> {
        if self.safe_mode && capability.risk() >= Risk::Medium {
            return Err(Denial::SafeMode);
        }
        if !self.granted.contains(&capability) {
            return Err(Denial::Undeclared(capability));
        }
        if capability.needs_confirmation() && !confirmed {
            return Err(Denial::NeedsConfirmation(capability));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undeclared_capability_is_denied() {
        let gate = CapabilityGate::new();
        assert_eq!(
            gate.check(Capability::FsRead, false),
            Err(Denial::Undeclared(Capability::FsRead))
        );
    }

    #[test]
    fn low_risk_passes_on_grant_alone() {
        let mut gate = CapabilityGate::new();
        gate.grant(Capability::FsRead);
        assert!(gate.check(Capability::FsRead, false).is_ok());
    }

    #[test]
    fn high_risk_requires_per_call_confirmation() {
        let mut gate = CapabilityGate::new();
        gate.grant(Capability::FsTrash);
        assert_eq!(
            gate.check(Capability::FsTrash, false),
            Err(Denial::NeedsConfirmation(Capability::FsTrash))
        );
        assert!(gate.check(Capability::FsTrash, true).is_ok());
    }

    #[test]
    fn safe_mode_blocks_medium_and_above_only() {
        let mut gate = CapabilityGate::new();
        gate.grant(Capability::FsRead);
        gate.grant(Capability::ProcessKill);
        gate.set_safe_mode(true);
        assert!(gate.check(Capability::FsRead, false).is_ok());
        assert_eq!(
            gate.check(Capability::ProcessKill, true),
            Err(Denial::SafeMode)
        );
    }
}
