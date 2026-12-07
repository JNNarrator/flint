//! Asking the user before a dangerous capability runs.
//!
//! The host is a library; the prompt is a window. So the host exposes a hook -
//! a function that is handed a request and a reply channel - and the UI
//! installs one. Nothing in this crate knows what a window is.
//!
//! # Why the plugin's call blocks
//!
//! From the plugin's side a capability request is synchronous: it writes a
//! frame and waits for the answer. That is fine - the request is handled on its
//! own thread, so a user taking ten seconds to decide does not stall the pipe.
//! What must not happen is the request being answered "yes" by default when
//! nobody is watching, so a missing or silent confirmer means **denied**.

use std::sync::mpsc::Sender;

use flint_protocol::Capability;

/// How long a plugin waits for the user to decide.
///
/// Long enough to read the prompt and think, short enough that a plugin which
/// is left hanging does not hold a thread forever.
pub const CONFIRM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// One prompt to show.
#[derive(Debug, Clone)]
pub struct ConfirmationRequest {
    pub plugin: String,
    /// Human-readable name, when the host knows it.
    pub plugin_name: String,
    pub capability: Capability,
    /// What the plugin wants to do, in the plugin's own words where possible.
    pub detail: String,
    /// The user's answer. `true` runs the capability.
    pub reply: Sender<bool>,
}

/// Installed by the UI.
pub type Confirmer = std::sync::Arc<dyn Fn(ConfirmationRequest) + Send + Sync>;
