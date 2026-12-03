use serde::{Deserialize, Serialize};

use crate::item::LauncherItem;

/// A user query, tagged with a generation so late results can be discarded.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Query {
    pub text: String,
    pub generation: u64,
}

impl Query {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            generation: 0,
        }
    }

    pub fn normalized(&self) -> String {
        self.text.trim().to_lowercase()
    }
}

/// Everything a plugin returns for one keystroke.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QueryResult {
    pub items: Vec<LauncherItem>,
    /// Wall time spent inside the plugins, in microseconds.
    pub took_us: u64,
    /// True when the result set was capped and more matches existed.
    pub truncated: bool,
}
