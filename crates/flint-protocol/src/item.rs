use serde::{Deserialize, Serialize};

/// Stable per-item handle. The host never assumes it is globally unique across
/// plugins; it is scoped to the plugin that produced the item.
pub type ItemId = u64;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Icon {
    /// A macOS bundle / Windows executable, resolved by the host.
    App { path: String },
    /// A file, resolved to a thumbnail or system icon by the host.
    File { path: String },
    /// A named glyph from the host's icon set.
    Symbol { name: String },
    /// A thumbnail or icon stored in the plugin's own blob storage.
    Blob { key: String },
    #[default]
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    Open,
    Reveal,
    CopyPath,
    Copy,
    /// Open the plugin's own window for this item.
    OpenWindow,
    Custom,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Action {
    pub id: String,
    pub title: String,
    pub kind: ActionKind,
    /// The action bound to Enter (exactly one per item).
    #[serde(default)]
    pub primary: bool,
}

impl Action {
    pub fn primary(id: impl Into<String>, title: impl Into<String>, kind: ActionKind) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            kind,
            primary: true,
        }
    }

    pub fn secondary(id: impl Into<String>, title: impl Into<String>, kind: ActionKind) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            kind,
            primary: false,
        }
    }
}

/// A single row in the launcher. Plugins produce these; the UI only renders.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LauncherItem {
    pub id: ItemId,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    /// A short label that gets a column of its own between the title and
    /// the subtitle, so that it lines up from row to row where a free-form
    /// `subtitle` would not. For what every row has one of: a source, a
    /// status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    #[serde(default)]
    pub icon: Icon,
    #[serde(default)]
    pub actions: Vec<Action>,
    /// Higher is better. Produced by ranking, not by the plugin.
    #[serde(default)]
    pub score: f32,
    /// Plugin id that produced this item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The filesystem path the item points at, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

impl LauncherItem {
    pub fn new(id: ItemId, title: impl Into<String>) -> Self {
        Self {
            id,
            title: title.into(),
            subtitle: None,
            caption: None,
            icon: Icon::None,
            actions: Vec::new(),
            score: 0.0,
            source: None,
            path: None,
        }
    }

    pub fn subtitle(mut self, value: impl Into<String>) -> Self {
        self.subtitle = Some(value.into());
        self
    }

    pub fn caption(mut self, value: impl Into<String>) -> Self {
        self.caption = Some(value.into());
        self
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = icon;
        self
    }

    pub fn path(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }

    pub fn source(mut self, source: impl Into<String>) -> Self {
        self.source = Some(source.into());
        self
    }

    pub fn action(mut self, action: Action) -> Self {
        self.actions.push(action);
        self
    }

    pub fn primary_action(&self) -> Option<&Action> {
        self.actions
            .iter()
            .find(|a| a.primary)
            .or_else(|| self.actions.first())
    }
}
