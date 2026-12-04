//! What happens when a plugin asks the host to do something.
//!
//! Four steps, in this order, every time:
//!
//! 1. **Parse** the capability name. An unknown string is refused, never passed
//!    through - a typo must not become an unhandled code path.
//! 2. **Check the gate.** Not declared, needs confirmation, safe mode.
//! 3. **Execute.**
//! 4. **Audit.** Every outcome, including the refusals. A control nobody can
//!    read afterwards is not a control.
//!
//! Step 3 is deliberately the shortest part of this file: the interesting
//! behaviour is what happens before it.

use std::str::FromStr;
use std::sync::{Arc, Mutex};

use flint_protocol::Capability;
use serde_json::Value;

use crate::audit::{ACTION_CALL, ACTION_REFUSE, AuditLog, AuditRecord};
use crate::gate::CapabilityGate;

/// Answer one `host` request from a plugin.
pub fn dispatch(
    plugin: &str,
    gate: &Mutex<CapabilityGate>,
    audit: &Arc<Mutex<AuditLog>>,
    capability: &str,
    args: &Value,
) -> Result<Value, String> {
    // 1. Parse. An unknown capability is a refusal, not a crash and not a
    //    passthrough.
    let Ok(parsed) = Capability::from_str(capability) else {
        audit.lock().unwrap_or_else(|e| e.into_inner()).record(
            AuditRecord::now(
                plugin,
                Capability::FsRead,
                ACTION_REFUSE,
                false,
                format!("unknown capability {capability:?}"),
            )
            .with_plan(""),
        );
        return Err(format!("unknown capability {capability:?}"));
    };

    // 2. The gate is the only place that decides.
    //
    //    `confirmed: false` because there is no confirmation flow yet: a
    //    high-risk capability is refused outright rather than quietly allowed.
    let checked = gate
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .check(plugin, parsed, false);
    if let Err(denial) = checked {
        audit
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .record(AuditRecord::now(
                plugin,
                parsed,
                ACTION_REFUSE,
                false,
                denial.to_string(),
            ));
        return Err(denial.to_string());
    }

    // 3. Execute.
    let outcome = execute(plugin, parsed, args);

    // 4. Audit, whatever happened.
    {
        let mut log = audit.lock().unwrap_or_else(|e| e.into_inner());
        match &outcome {
            Ok(_) => log.record(AuditRecord::now(
                plugin,
                parsed,
                ACTION_CALL,
                true,
                summarise(args),
            )),
            Err(error) => log.record(AuditRecord::now(
                plugin,
                parsed,
                ACTION_CALL,
                false,
                format!("{}: {error}", summarise(args)),
            )),
        }
    }
    outcome
}

/// Run the capability.
///
/// Everything not implemented yet says so explicitly. Silence would let a
/// plugin believe its request was honoured.
fn execute(plugin: &str, capability: Capability, _args: &Value) -> Result<Value, String> {
    let _ = plugin;
    // Step 7.4 fills in storage.kv. Until then every granted capability says so
    // explicitly rather than returning a silent success the plugin would
    // believe.
    Err(format!(
        "capability not implemented yet: {} (risk {:?})",
        capability.as_str(),
        capability.risk()
    ))
}

/// A short, log-safe description of the arguments.
///
/// Truncated on purpose: an audit log that can be filled with a plugin's
/// megabyte payload is an audit log that stops being readable.
fn summarise(args: &Value) -> String {
    let text = args.to_string();
    let mut out: String = text.chars().take(120).collect();
    if text.chars().count() > 120 {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::AuditLog;
    use flint_protocol::Risk;

    fn setup(granted: &[Capability]) -> (Arc<Mutex<CapabilityGate>>, Arc<Mutex<AuditLog>>) {
        let gate = Arc::new(Mutex::new(CapabilityGate::new()));
        for capability in granted {
            gate.lock().unwrap().grant("dev.demo", *capability);
        }
        (gate, Arc::new(Mutex::new(AuditLog::new(100))))
    }

    #[test]
    fn an_unknown_capability_is_refused_and_audited() {
        let (gate, audit) = setup(&[]);
        let result = dispatch("dev.demo", &gate, &audit, "fs.teleport", &Value::Null);

        assert!(result.is_err());
        assert!(result.unwrap_err().contains("unknown capability"));
        let records = audit.lock().unwrap();
        assert_eq!(records.len(), 1);
        assert!(!records.records()[0].allowed);
    }

    #[test]
    fn an_undeclared_capability_is_refused_by_the_gate() {
        let (gate, audit) = setup(&[]);
        let result = dispatch("dev.demo", &gate, &audit, "storage.kv", &Value::Null);

        assert!(result.unwrap_err().contains("did not declare"));
        let records = audit.lock().unwrap();
        assert_eq!(records.len(), 1, "a refusal must be recorded");
        assert_eq!(records.records()[0].capability, Capability::StorageKv);
    }

    #[test]
    fn a_granted_capability_reaches_execution() {
        let (gate, audit) = setup(&[Capability::StorageKv]);
        let result = dispatch("dev.demo", &gate, &audit, "storage.kv", &Value::Null);

        // Not implemented yet, but it got past the gate - which is what this
        // test is about.
        let error = result.unwrap_err();
        assert!(error.contains("not implemented"), "got {error}");

        let records = audit.lock().unwrap();
        assert_eq!(records.len(), 1);
        assert!(
            !records.records()[0].allowed,
            "a failed call is not a success"
        );
        assert_eq!(records.records()[0].action, ACTION_CALL);
    }

    #[test]
    fn a_high_risk_capability_without_confirmation_is_refused() {
        // Medium risk passes on a standing grant; High and Critical need a
        // per-call confirmation, which does not exist yet - so they are refused
        // rather than quietly allowed.
        let (gate, audit) = setup(&[Capability::FsTrash]);
        let result = dispatch("dev.demo", &gate, &audit, "fs.trash", &Value::Null);

        let error = result.unwrap_err();
        assert!(error.contains("confirmation"), "got {error}");
        assert_eq!(Capability::FsTrash.risk(), Risk::High);
    }

    #[test]
    fn a_medium_risk_capability_passes_on_a_standing_grant() {
        let (gate, audit) = setup(&[Capability::ClipboardWrite]);
        let result = dispatch("dev.demo", &gate, &audit, "clipboard.write", &Value::Null);
        assert!(
            result.unwrap_err().contains("not implemented"),
            "medium risk is gated by the grant, not by a per-call prompt"
        );
    }

    #[test]
    fn arguments_are_truncated_in_the_log() {
        let long = serde_json::json!({ "text": "x".repeat(1000) });
        let summary = summarise(&long);
        assert!(
            summary.chars().count() <= 121,
            "got {} chars",
            summary.chars().count()
        );
        assert!(summary.ends_with('…'));
    }

    #[test]
    fn safe_mode_stops_everything_medium_and_above() {
        let (gate, audit) = setup(&[Capability::ClipboardWrite]);
        gate.lock().unwrap().set_safe_mode(true);
        let result = dispatch("dev.demo", &gate, &audit, "clipboard.write", &Value::Null);
        assert!(result.unwrap_err().contains("safe mode"));
    }
}
