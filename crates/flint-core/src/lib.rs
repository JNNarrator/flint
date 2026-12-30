//! UI-agnostic launcher core: ranking, the full-disk index, frecency, and
//! the text-editor grammar every input surface shares.
//!
//! This crate knows nothing about GPUI, macOS or Windows. That is deliberate:
//! the shell is replaceable, the engine is not.

pub mod editor;
pub mod frecency;
pub mod query_syntax;
pub mod ranking;
pub mod slab;
pub mod typo;

pub use editor::EditorModel;
pub use frecency::Frecency;
pub use query_syntax::Filters;
pub use ranking::{RankInput, fuzzy_score, fuzzy_score_ci};
pub use slab::{Hit, Kind, SlabIndex, SlabStats};
pub use typo::{Correction, Dictionary, damerau_levenshtein};
