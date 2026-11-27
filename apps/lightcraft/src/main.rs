//! LightCraft desktop app (see the `lightcraft` library for options).
#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

fn main() -> eframe::Result {
    lightcraft::run(lightcraft::Brand::LightCraft)
}
