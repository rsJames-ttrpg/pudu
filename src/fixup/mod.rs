//! Fixups: per-package `fixups.toml` files that correct how pudu handles one
//! package (S7a). This module is the pure model: parsing a file, evaluating
//! `cfg()` predicates and merging sections. Loading from disk and applying the
//! result belong to later tasks.

pub mod cfg;
pub mod load;
pub mod registry;
pub mod schema;
pub mod snapshot;
pub use load::FixupSet;
pub use schema::Layer;
