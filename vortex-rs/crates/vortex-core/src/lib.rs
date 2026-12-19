//! Headless engine for the Rust port of Vortex.
//!
//! Module names mirror the upstream TypeScript extensions they port
//! (see `vortex-rs/UPSTREAM.md`) so monthly upstream syncs map cleanly.

pub mod archive;
pub mod backups;
pub mod categories;
pub mod collections;
pub mod crash;
pub mod conflicts;
pub mod deploy;
pub mod discovery;
pub mod download;
pub mod download_queue;
pub mod engine;
pub mod exe_icon;
pub mod external_changes;
pub mod feeds;
pub mod fsops;
pub mod game_settings;
pub mod games;
pub mod gamestore;
pub mod import;
pub mod ini_tweaks;
pub mod health_check;
pub mod install;
pub mod installer_dialog;
pub mod interface;
pub mod ipc;
pub mod mod_install;
pub mod mod_meta;
pub mod mod_updates;
pub mod load_order;
pub mod nexus;
pub mod notifications;
pub mod plugin_list;
pub mod profiles;
pub mod question;
pub mod starter;
pub mod state;
pub mod support;
pub mod storage;
pub mod storage_ops;
pub mod tools;
pub mod updater;
