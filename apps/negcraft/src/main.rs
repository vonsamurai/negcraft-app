//! NegCraft: the standalone film-negative app. Same engine and editor as LightCraft, its own name,
//! settings folder (`~/Library/Application Support/NegCraft`) and library (`~/Pictures/NegCraft
//! Library`, env `NEGCRAFT_LIBRARY`). Imported scans are converted on arrival (Batch Crop + WB),
//! and it opens on the Negative panel with the scopes.
//!
//! Usage: `negcraft [--library DIR | --memory] [--control <port>] [files or folders…]`
#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

fn main() -> eframe::Result {
    lightcraft::run(lightcraft::Brand::NegCraft)
}
