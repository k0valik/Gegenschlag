#![recursion_limit = "256"]
#![allow(
    clippy::collapsible_if,
    clippy::too_many_arguments,
    clippy::type_complexity
)]
//! Trimmed FragLight recording engine library for Gegenschlag.
//!
//! The pure sidecar modules (`camera`, `planner`, `preset`, `protocol`) are platform-neutral and
//! unit-tested on Linux and Windows. The recording engine (`rec`, `hud`) compiles on both platforms
//! but its HLAE/CS2 orchestration is only usable on Windows.

#[macro_use]
pub mod i18n;
pub mod camera;
pub mod geometry;
pub mod hud;
pub mod planner;
pub mod preset;
pub mod protocol;
pub mod rec;
