//! Spark Protocol data model.
//!
//! Everything that crosses a boundary — host <-> plugin, core <-> UI — is
//! described here. No logic, no platform code, no UI types. This crate is the
//! contract that keeps the shell replaceable.

pub mod capability;
pub mod detail;
pub mod item;
pub mod query;
pub mod window;

pub use capability::{Capability, Risk};
pub use detail::{Detail, Field};
pub use item::{Action, ActionKind, Icon, ItemId, LauncherItem};
pub use query::{Query, QueryResult};
#[allow(deprecated)]
pub use window::WindowMode;
pub use window::{
    FieldKind, FormField, ListFilter, NoticeLevel, Retention, TreeNode, View, WindowEvent,
    WindowEventKind, WindowRequest, WindowResponse,
};
