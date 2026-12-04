//! Plugin windows.
//!
//! A plugin cannot draw. It answers one question - "given this text, what
//! should the user see?" - and the host renders the answer. That keeps the
//! launcher's visual language intact no matter what a third party does, and it
//! means a plugin never has to know whether its window is attached to the
//! launcher or floating on its own.
//!
//! # Input belongs to the window
//!
//! The launcher's search box is a search box. A plugin window has its own input
//! area, edited by the host but owned by the window: opening a JSON formatter
//! must not turn the search box into a text editor, and going back to search
//! must not lose what was typed.

use serde::{Deserialize, Serialize};

use crate::item::{Icon, LauncherItem};

/// How long a window's state lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Retention {
    /// Lives as long as the process. Default.
    #[default]
    Session,
    /// Written to disk and restored on the next launch. Requires `ui.window.persist`.
    Persistent,
}

/// Severity of a notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoticeLevel {
    Info,
    Success,
    Warning,
    Error,
}

/// What a plugin asks the host to draw.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum View {
    /// A read-only block of text. `mono` asks for a monospaced face.
    Text { content: String, mono: bool },
    /// Rows, rendered by the launcher's existing list renderer.
    List { items: Vec<LauncherItem> },
    /// One line of status.
    Notice { level: NoticeLevel, message: String },
}

impl View {
    pub fn text(content: impl Into<String>) -> Self {
        View::Text {
            content: content.into(),
            mono: false,
        }
    }

    pub fn mono(content: impl Into<String>) -> Self {
        View::Text {
            content: content.into(),
            mono: true,
        }
    }

    pub fn notice(level: NoticeLevel, message: impl Into<String>) -> Self {
        View::Notice {
            level,
            message: message.into(),
        }
    }

    /// One-line summary, for logs and window titles.
    pub fn summary(&self) -> String {
        match self {
            View::Text { content, .. } => content.chars().take(60).collect(),
            View::List { items } => format!("{} 项", items.len()),
            View::Notice { message, .. } => message.clone(),
        }
    }
}

/// The initial state of a window the plugin wants to open.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowRequest {
    pub title: String,
    #[serde(default)]
    pub icon: Icon,
    /// Caption for the window's own input area, e.g. "JSON".
    #[serde(default)]
    pub input_label: String,
    #[serde(default)]
    pub input: String,
    pub view: View,
    #[serde(default)]
    pub retention: Retention,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WindowEventKind {
    /// The text in the window's input area changed.
    Input,
    /// Enter was pressed inside the window.
    Submit,
    /// The window is being closed.
    Close,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowEvent {
    pub window: u64,
    pub kind: WindowEventKind,
    /// The window's complete input text.
    ///
    /// Full text, not a delta: deltas need both sides to agree on a cursor
    /// position across a process boundary, and one dropped event desynchronises
    /// them permanently. A few kilobytes is a cheap price for never being wrong.
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowResponse {
    pub view: View,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_request_round_trips() {
        let request = WindowRequest {
            title: "JSON".into(),
            icon: Icon::Symbol {
                name: "braces".into(),
            },
            input_label: "JSON".into(),
            input: "{}".into(),
            view: View::notice(NoticeLevel::Success, "有效"),
            retention: Retention::Persistent,
        };
        let json = serde_json::to_string(&request).unwrap();
        let back: WindowRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(back, request);
    }

    #[test]
    fn optional_fields_have_defaults() {
        // A minimal plugin should not have to send every field.
        let json = r#"{"title":"T","view":{"Notice":{"level":"Info","message":"hi"}}}"#;
        let request: WindowRequest = serde_json::from_str(json).unwrap();
        assert_eq!(request.input_label, "");
        assert_eq!(request.retention, Retention::Session);
    }

    #[test]
    fn every_view_summarises() {
        assert_eq!(View::text("hello").summary(), "hello");
        assert_eq!(View::List { items: Vec::new() }.summary(), "0 项");
    }
}
