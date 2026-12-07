use std::collections::{HashMap, HashSet};

use flint_protocol::{Capability, Risk};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Denial {
    #[error("plugin {plugin:?} did not declare capability {capability}")]
    Undeclared {
        plugin: String,
        capability: Capability,
    },
    #[error("plugin {plugin:?}: capability {capability} requires explicit user confirmation")]
    NeedsConfirmation {
        plugin: String,
        capability: Capability,
    },
    #[error("host is in safe mode; all privileged operations are suspended")]
    SafeMode,
}

/// The single choke point for privileged operations.
///
/// The gate does not execute anything itself - it answers "may this plugin run
/// this?". Execution lives in the capability implementations so that the
/// decision can be audited independently of the effect.
///
/// Grants are **per plugin**. A shared grant set would mean that approving
/// `fs.read` for a file search plugin silently grants it to every other plugin,
/// which is exactly the confusion the capability model exists to prevent.
#[derive(Debug, Default)]
pub struct CapabilityGate {
    grants: HashMap<String, HashSet<Capability>>,
    /// Capabilities the user said "always allow" for.
    ///
    /// Separate from `grants` because they mean different things: a grant is
    /// "the manifest declared this and it was accepted", an `always` is "a human
    /// looked at this specific action and said do not ask again". Only the
    /// second one satisfies a per-call confirmation.
    always: HashMap<String, HashSet<Capability>>,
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

    pub fn grant(&mut self, plugin: &str, capability: Capability) {
        self.grants
            .entry(plugin.to_string())
            .or_default()
            .insert(capability);
    }

    /// Remember that the user said "always allow" for this plugin and action.
    pub fn grant_always(&mut self, plugin: &str, capability: Capability) {
        self.always
            .entry(plugin.to_string())
            .or_default()
            .insert(capability);
    }

    pub fn is_always(&self, plugin: &str, capability: Capability) -> bool {
        self.always
            .get(plugin)
            .is_some_and(|set| set.contains(&capability))
    }

    /// Everything the user has permanently allowed, for the settings screen.
    pub fn always_for(&self, plugin: &str) -> Vec<Capability> {
        let mut out: Vec<Capability> = self
            .always
            .get(plugin)
            .map(|set| set.iter().copied().collect())
            .unwrap_or_default();
        out.sort_by_key(|capability| capability.as_str());
        out
    }

    /// Every permanent allowance, for writing to disk.
    pub fn always_all(&self) -> Vec<(String, Vec<Capability>)> {
        let mut out: Vec<(String, Vec<Capability>)> = self
            .always
            .iter()
            .map(|(plugin, set)| {
                let mut list: Vec<Capability> = set.iter().copied().collect();
                list.sort_by_key(|capability| capability.as_str());
                (plugin.clone(), list)
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Drop a permanent allowance. Used by "forget this plugin" and by a user
    /// who changed their mind.
    pub fn revoke_always(&mut self, plugin: &str, capability: Capability) -> bool {
        self.always
            .get_mut(plugin)
            .is_some_and(|set| set.remove(&capability))
    }

    pub fn revoke(&mut self, plugin: &str, capability: Capability) -> bool {
        self.grants
            .get_mut(plugin)
            .is_some_and(|set| set.remove(&capability))
    }

    /// Drop everything a plugin was granted. Called when it is unloaded, so a
    /// reinstalled plugin starts from a clean slate instead of inheriting the
    /// old one's permissions.
    pub fn forget(&mut self, plugin: &str) -> bool {
        self.grants.remove(plugin).is_some()
    }

    pub fn is_granted(&self, plugin: &str, capability: Capability) -> bool {
        self.grants
            .get(plugin)
            .is_some_and(|set| set.contains(&capability))
    }

    pub fn grants_for(&self, plugin: &str) -> Vec<Capability> {
        let mut out: Vec<Capability> = self
            .grants
            .get(plugin)
            .map(|set| set.iter().copied().collect())
            .unwrap_or_default();
        out.sort_by_key(|c| *c as u8);
        out
    }

    /// `confirmed` is whether the user approved *this specific* execution.
    /// High and critical risk capabilities never pass on a standing grant
    /// alone; that is the whole point of the Plan -> Preview -> Confirm loop.
    pub fn check(
        &self,
        plugin: &str,
        capability: Capability,
        confirmed: bool,
    ) -> Result<(), Denial> {
        if self.safe_mode && capability.risk() >= Risk::Medium {
            return Err(Denial::SafeMode);
        }
        if !self.is_granted(plugin, capability) {
            return Err(Denial::Undeclared {
                plugin: plugin.to_string(),
                capability,
            });
        }
        // "Always allow" is a standing confirmation for this plugin and this
        // capability - the user already answered the question.
        if capability.needs_confirmation() && !confirmed && !self.is_always(plugin, capability) {
            return Err(Denial::NeedsConfirmation {
                plugin: plugin.to_string(),
                capability,
            });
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
        assert!(matches!(
            gate.check("a", Capability::FsRead, false),
            Err(Denial::Undeclared { .. })
        ));
    }

    #[test]
    fn low_risk_passes_on_grant_alone() {
        let mut gate = CapabilityGate::new();
        gate.grant("a", Capability::FsRead);
        assert!(gate.check("a", Capability::FsRead, false).is_ok());
    }

    #[test]
    fn high_risk_requires_per_call_confirmation() {
        let mut gate = CapabilityGate::new();
        gate.grant("a", Capability::FsTrash);
        assert!(matches!(
            gate.check("a", Capability::FsTrash, false),
            Err(Denial::NeedsConfirmation { .. })
        ));
        assert!(gate.check("a", Capability::FsTrash, true).is_ok());
    }

    #[test]
    fn grants_do_not_leak_between_plugins() {
        let mut gate = CapabilityGate::new();
        gate.grant("a", Capability::FsRead);
        // The whole point of per-plugin buckets.
        assert!(gate.check("b", Capability::FsRead, false).is_err());
        assert!(gate.check("a", Capability::FsRead, false).is_ok());
    }

    #[test]
    fn forgetting_a_plugin_drops_its_grants() {
        let mut gate = CapabilityGate::new();
        gate.grant("a", Capability::FsRead);
        assert!(gate.forget("a"));
        assert!(!gate.is_granted("a", Capability::FsRead));
        assert!(gate.grants_for("a").is_empty());
    }

    #[test]
    fn safe_mode_blocks_medium_and_above_only() {
        let mut gate = CapabilityGate::new();
        gate.grant("a", Capability::FsRead);
        gate.grant("a", Capability::ProcessKill);
        gate.set_safe_mode(true);
        assert!(gate.check("a", Capability::FsRead, false).is_ok());
        assert_eq!(
            gate.check("a", Capability::ProcessKill, true),
            Err(Denial::SafeMode)
        );
    }
}
