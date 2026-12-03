//! UI-agnostic launcher core: ranking, the full-disk index, and frecency.
//!
//! This crate knows nothing about GPUI, macOS or Windows. That is deliberate:
//! the shell is replaceable, the engine is not.

pub mod frecency;
pub mod ranking;
pub mod slab;

pub use frecency::Frecency;
pub use ranking::{RankInput, fuzzy_score, fuzzy_score_ci};
pub use slab::{Hit, Kind, SlabIndex, SlabStats};
