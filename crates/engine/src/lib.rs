//! Merged Gegenschlag engine library.
//!
//! The former workspace crates live as modules in this single crate:
//! `core` (rules/economy/vision), `gsi`, `capture`, and `vision_runtime`.
//! Binary targets live in `src/main.rs` and `src/bin/`.

pub mod capture;
pub mod core;
pub mod economy_eval;
pub mod gsi;
pub mod vision_runtime;
