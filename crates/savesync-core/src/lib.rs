//! SaveSync engine: save discovery, snapshot store and crash-safe restore.
//!
//! Module boundaries (SCOPE §15): only [`fsx`] mutates the filesystem, and
//! [`discovery`]/[`resolve`] are read-only.

mod capture;
pub mod config;
pub mod discovery;
mod error;
pub mod fsx;
pub mod manifest;
pub mod model;
pub mod platform;
pub mod resolve;
pub mod seam;
pub mod store;

pub use capture::{Captured, capture};
pub use error::{Error, Result};
