//! Headless engine for the Rust port of Vortex.
//!
//! Module names mirror the upstream TypeScript extensions they port
//! (see `vortex-rs/UPSTREAM.md`) so monthly upstream syncs map cleanly.

pub mod archive;
pub mod download;
pub mod fsops;
pub mod games;
pub mod gamestore;
pub mod install;
pub mod nexus;
