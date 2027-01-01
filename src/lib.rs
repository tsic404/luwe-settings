//! LUWE settings center.

pub mod composition;
pub mod controller;
pub mod display;
pub mod dnd;
pub mod locale;
pub mod model;
pub mod pages;
pub mod preferences;
pub mod presentation;
pub mod services;

#[cfg(test)]
mod tests;

pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
