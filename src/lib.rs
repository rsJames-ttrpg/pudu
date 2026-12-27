//! pudu — translate `pnpm-lock.yaml` into Buck2 build rules.
//!
//! No public API is committed in v1.

pub mod buck;
pub mod cache;
pub mod cli;
pub mod config;
pub mod error;
pub mod fetch;
pub mod fixup;
mod fsutil;
pub mod lock;
pub mod packages;
pub mod platform;
pub mod registry;
pub mod scripts;
pub mod tarball;
pub mod workspace;
