//! UI-agnostic launcher core: ranking, the file index, and frecency.
//!
//! This crate knows nothing about GPUI, macOS or Windows. That is deliberate:
//! the shell is replaceable, the engine is not.

pub mod frecency;
pub mod index;
pub mod ranking;

pub use frecency::Frecency;
pub use index::{EntryKind, FileEntry, FileIndex, IndexStats};
pub use ranking::{RankInput, fuzzy_score};
