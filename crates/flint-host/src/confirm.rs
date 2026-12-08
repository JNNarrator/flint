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

use flint_protocol::{Capability, Risk};

/// What the user chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Run it this time; ask again next time.
    AllowOnce,
    /// Run it, and stop asking for this plugin and this capability.
    AllowAlways,
    Deny,
}

/// How long a plugin waits for the user to decide.
///
/// Long enough to read the prompt and think, short enough that a plugin which
/// is left hanging does not hold a thread forever.
pub const CONFIRM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// One prompt to show.
///
/// The host fills in what it knows - the capability, its risk, the concrete
/// objects involved - so the UI can render a sentence instead of dumping the
/// plugin's arguments as JSON. A user deciding whether to allow a deletion
/// should be reading a list of paths, not parsing a payload.
#[derive(Debug, Clone)]
pub struct ConfirmationRequest {
    pub plugin: String,
    /// Human-readable name, when the host knows it.
    pub plugin_name: String,
    pub capability: Capability,
    pub risk: Risk,
    /// One line: what is about to happen, in the user's terms.
    pub headline: String,
    /// The specifics: paths, process names, application names.
    pub details: Vec<String>,
    /// What this capability lets the plugin do, in plain language.
    ///
    /// The headline says what is about to happen *now*; this says what the
    /// permission means *in general*, so a user answering the third prompt in a
    /// row still knows what they are agreeing to.
    pub consequence: String,
    /// The user's answer.
    pub reply: Sender<Decision>,
}

impl ConfirmationRequest {
    /// How many detail lines to show before collapsing the rest into a count.
    pub const MAX_DETAILS: usize = 6;
}

/// Installed by the UI.
pub type Confirmer = std::sync::Arc<dyn Fn(ConfirmationRequest) + Send + Sync>;
