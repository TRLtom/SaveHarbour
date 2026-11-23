//! SaveSync engine: save discovery, snapshot store and crash-safe restore.
//!
//! Module boundaries (SCOPE §15): only [`fsx`] mutates the filesystem, and
//! [`discovery`]/[`resolve`] are read-only.

pub mod config;
pub mod discovery;
mod error;
pub mod fsx;
pub mod manifest;
pub mod model;
pub mod platform;
pub mod resolve;
pub mod seam;

pub use error::{Error, Result};
