//! Headless engine for the Rust port of Vortex.
//!
//! Module names mirror the upstream TypeScript extensions they port
//! (see `vortex-rs/UPSTREAM.md`) so monthly upstream syncs map cleanly.

pub mod archive;
pub mod collections;
pub mod deploy;
pub mod download;
pub mod engine;
pub mod fsops;
pub mod game_settings;
pub mod games;
pub mod gamestore;
pub mod install;
pub mod installer_dialog;
pub mod ipc;
pub mod nexus;
pub mod plugin_list;
pub mod profiles;
pub mod starter;
pub mod state;
pub mod tools;
