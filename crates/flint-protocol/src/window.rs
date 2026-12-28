//! Plugin windows.
//!
//! A plugin cannot draw. It answers one question - "given this text, what
//! should the user see?" - and the host renders the answer. That keeps the
//! launcher's visual language intact no matter what a third party does, and it
//! means a plugin never has to know anything about window chrome: every
//! plugin window is a tab in the host's shared tabbed workspace.
//!
//! # Input belongs to the window
//!
//! The launcher's search box is a search box. A plugin window has its own input
//! area, edited by the host but owned by the window: opening a JSON formatter
//! must not turn the search box into a text editor, and going back to search
//! must not lose what was typed.

use serde::{Deserialize, Serialize};

use crate::item::{Action, Icon, ItemId, LauncherItem};

/// How long a window's state lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Retention {
    /// Lives as long as the process. Default.
    #[default]
    Session,
    /// Written to disk and restored on the next launch. Requires `ui.window.persist`.
    Persistent,
}

/// Legacy placement hint from a plugin manifest.
///
/// Every plugin window now opens as a tab in the shared tabbed workspace.
/// This enum is kept only so manifests declaring `window = "attached"` or
/// `window = "detached"` still parse; the host ignores it.
#[deprecated(note = "plugin windows always open in the shared tabbed workspace")]
#[allow(deprecated)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum WindowMode {
    /// Legacy attached placement; no longer honoured.
    #[default]
    Attached,
    /// Legacy detached placement; no longer honoured.
    Detached,
}

/// Severity of a notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoticeLevel {
    Info,
    Success,
    Warning,
    Error,
}

/// One selectable filter chip above a list view.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListFilter {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub selected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    /// Which row this chip belongs to.
    ///
    /// A window's *modes* (依赖体检's 可升级 / 缓存) are not filters over the
    /// rows: switching one replaces the rows entirely, and the filter chips
    /// then appear and disappear with the mode. Sharing one row made that bar
    /// change length from view to view, which reads as a glitch. `Some("mode")`
    /// puts the chip on its own row, drawn as a segmented control; `None` is
    /// the ordinary filter row. The field is additive, so a host that predates
    /// it simply draws every chip in the one row, as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

/// What a plugin asks the host to draw.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum View {
    /// A read-only block of text. `mono` asks for a monospaced face.
    Text { content: String, mono: bool },
    /// Rows, rendered by the launcher's existing list renderer.
    List {
        items: Vec<LauncherItem>,
        /// Optional facet filters shown as chips above the rows.
        #[serde(default)]
        filters: Vec<ListFilter>,
        /// Optional toolbar actions shown above the rows.
        #[serde(default)]
        actions: Vec<Action>,
    },
    /// One line of status.
    Notice { level: NoticeLevel, message: String },
    /// A collapsible tree. Used by tools that answer with structure - a JSON
    /// formatter shows its document as a tree rather than a flat list. The host
    /// renders expand/collapse, a search filter and copy actions; the plugin
    /// only hands over the data.
    Tree { root: TreeNode },
    /// A small form: a set of fields plus a submit label. The host renders the
    /// fields and, on submit, sends a `Submit` event whose `values` carry one
    /// entry per field key. Used by plugins that need a one-shot input (rename,
    /// new item, parameters) without building their own input handling.
    Form {
        fields: Vec<FormField>,
        /// Label on the submit button, e.g. "保存". Empty means "提交".
        #[serde(default)]
        submit: String,
    },
}

/// One field of a [`View::Form`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FormField {
    /// Identifier the plugin keys the submitted value by.
    pub key: String,
    /// Visible label.
    pub label: String,
    #[serde(default)]
    pub kind: FieldKind,
    /// Initial value.
    #[serde(default)]
    pub value: String,
    /// Options for [`FieldKind::Select`]; a toggle ignores them.
    #[serde(default)]
    pub options: Vec<String>,
    /// Placeholder for text / number fields.
    #[serde(default)]
    pub placeholder: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum FieldKind {
    #[default]
    Text,
    Number,
    /// A yes/no switch. The submitted value is `"true"` or `"false"`.
    Toggle,
    /// One of `options`. The submitted value is the chosen option.
    Select,
}

/// One node of a [`View::Tree`].
///
/// A container has children and no value; a leaf has a value and no children.
/// Keeping the two apart (rather than an optional value on every node) is what
/// lets the host render a leaf's value and a container's expand toggle without
/// guessing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TreeNode {
    pub key: String,
    /// The leaf value; empty for a container that only has children.
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub children: Vec<TreeNode>,
}

impl TreeNode {
    /// Is this node a leaf (has no children)? A container has children; a leaf
    /// has a value and none. Keeping the two apart is what lets the host render
    /// a leaf's value and a container's expand toggle without guessing.
    pub fn is_leaf(&self) -> bool {
        self.children.is_empty()
    }

    /// Number of nodes under this one, for a window title and summaries.
    pub fn size(&self) -> usize {
        1 + self
            .children
            .iter()
            .map(|child| child.size())
            .sum::<usize>()
    }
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
            View::List { items, .. } => format!("{} 项", items.len()),
            View::Notice { message, .. } => message.clone(),
            View::Tree { root } => format!("{} 节点", root.size()),
            View::Form { fields, .. } => format!("{} 个字段", fields.len()),
        }
    }
}

impl View {
    /// A tree view, for plugins that answer with structure.
    pub fn tree(root: TreeNode) -> Self {
        View::Tree { root }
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
    /// The window's input is a code editor: the host renders it with line
    /// numbers and syntax highlighting, and keeps it editable while validation
    /// notices arrive — a notice renders beside the editor, never over it.
    /// Without this flag a notice view replaces the window's body.
    #[serde(default)]
    pub editor: bool,
    #[serde(default)]
    pub retention: Retention,
    /// The window's initial size in pixels, if the plugin wants a bigger one
    /// than the host's default. The window stays user-resizable either way -
    /// this is a starting point, not a cage. A formatter with a split editor
    /// and tree needs room; a notice does not.
    #[serde(default)]
    pub size_hint: Option<(u32, u32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WindowEventKind {
    /// The text in the window's input area changed.
    Input,
    /// Enter was pressed inside the window.
    Submit,
    /// A list row, filter chip, or toolbar action was activated.
    Action,
    /// The window is being closed.
    Close,
    /// Something outside the window changed the plugin's state (a clipboard
    /// change, a background result). The host asks for a fresh view; a plugin
    /// that does not know this kind still answers with its current view.
    Refresh,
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
    /// For `Action`: the list row that was activated, when the action is per-item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<ItemId>,
    /// For `Action`: the action or chip id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// For `Submit`: the form's field values, keyed by `FormField.key`.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub values: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowResponse {
    pub view: View,
    /// Set the window's input text from inside the plugin - used after
    /// loading a file, so the editor shows what was read rather than the
    /// command that read it. `None` leaves the input alone.
    #[serde(default)]
    pub input: Option<String>,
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
            editor: false,
            retention: Retention::Persistent,
            size_hint: None,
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
    fn a_filter_group_is_optional_and_round_trips() {
        // No group: the ordinary filter row, and nothing extra on the wire.
        let plain = ListFilter {
            id: "filter:brew".into(),
            label: "brew".into(),
            selected: false,
            count: Some(3),
            group: None,
        };
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("group"), "{json}");
        assert_eq!(serde_json::from_str::<ListFilter>(&json).unwrap(), plain);

        // A mode chip keeps its group, so the host can draw it on its own row.
        let mode = ListFilter {
            id: "filter:caches".into(),
            label: "缓存".into(),
            selected: true,
            count: None,
            group: Some("mode".into()),
        };
        let json = serde_json::to_string(&mode).unwrap();
        assert!(json.contains("\"group\":\"mode\""), "{json}");
        assert_eq!(serde_json::from_str::<ListFilter>(&json).unwrap(), mode);
    }

    #[test]
    fn every_view_summarises() {
        assert_eq!(View::text("hello").summary(), "hello");
        assert_eq!(
            View::List {
                items: Vec::new(),
                filters: Vec::new(),
                actions: Vec::new(),
            }
            .summary(),
            "0 项"
        );
    }

    #[test]
    fn a_tree_view_round_trips_and_counts() {
        let root = TreeNode {
            key: "root".into(),
            value: "{}".into(),
            children: vec![
                TreeNode {
                    key: "name".into(),
                    value: "Flint".into(),
                    children: vec![],
                },
                TreeNode {
                    key: "nested".into(),
                    value: String::new(),
                    children: vec![TreeNode {
                        key: "deep".into(),
                        value: "1".into(),
                        children: vec![],
                    }],
                },
            ],
        };
        let view = View::tree(root.clone());
        let json = serde_json::to_string(&view).unwrap();
        let back: View = serde_json::from_str(&json).unwrap();
        assert_eq!(back, view);

        // A container has children; a leaf (value, no children) is the reverse.
        assert!(root.children[0].is_leaf(), "name is a leaf");
        assert!(!root.children[1].is_leaf(), "nested is a container");
        assert!(root.children[1].children[0].is_leaf(), "deep is a leaf");
        assert_eq!(view.summary(), "4 节点");
    }

    #[test]
    fn a_form_view_round_trips_and_submit_carries_values() {
        let view = View::Form {
            submit: "保存".into(),
            fields: vec![
                FormField {
                    key: "name".into(),
                    label: "名称".into(),
                    kind: FieldKind::Text,
                    value: "x".into(),
                    options: vec![],
                    placeholder: String::new(),
                },
                FormField {
                    key: "dry".into(),
                    label: "预览".into(),
                    kind: FieldKind::Toggle,
                    value: "true".into(),
                    options: vec![],
                    placeholder: String::new(),
                },
            ],
        };
        let json = serde_json::to_string(&view).unwrap();
        let back: View = serde_json::from_str(&json).unwrap();
        assert_eq!(back, view);
        assert_eq!(view.summary(), "2 个字段");

        let mut values = std::collections::BTreeMap::new();
        values.insert("name".to_string(), "y".to_string());
        let event = WindowEvent {
            window: 1,
            kind: WindowEventKind::Submit,
            text: String::new(),
            item: None,
            action: None,
            values,
        };
        let json = serde_json::to_string(&event).unwrap();
        let back: WindowEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(back.values.get("name").map(String::as_str), Some("y"));
    }
}
