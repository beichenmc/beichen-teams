#![forbid(unsafe_code)]
//! `teams-core` — Pure-Rust core for the BeichenMC Teams WASM plugin.
//!
//! Covers team creation/disband, roles (`Owner`, `Admin`, `Member`), invites,
//! mutual alliances, friendly-fire policy, stats/KDR leaderboards, and YAML persistence.

pub mod config;
pub mod model;
pub mod store;
