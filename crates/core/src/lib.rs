//! Logica dell'app indipendente da Tauri, così si può provare con `cargo test`.

pub mod app_update;
pub mod backup;
pub mod catalog;
pub mod coalesce;
pub mod country;
pub mod error;
pub mod fetch_clock;
pub mod file_check;
pub mod installer;
pub mod manifest;
pub mod net;
pub mod pace;
pub mod public_ip;
pub mod registry;
pub mod safe_json;
pub mod settings;
pub mod signing;
#[cfg(test)]
mod signing_fixtures;
pub mod site;
pub mod store;
pub mod sync;
pub mod update;

pub use error::{Error, Result};
