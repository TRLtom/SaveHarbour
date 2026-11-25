//! SaveHarbour engine: save discovery, snapshot store and crash-safe restore.
//!
//! Module boundaries (SCOPE §15), checked by `tests/architecture.rs`:
//! - only [`fsx`] mutates the filesystem;
//! - only [`restore`] can build the writer that changes save roots;
//! - [`store`] does not depend on [`platform`];
//! - [`discovery`] and [`resolve`] are read-only;
//! - [`sync`] works through engine, store and backends, never on files itself;
//! - secrets are only opened where they are stored or handed to rclone.

pub mod backend;
mod capture;
pub mod config;
pub mod credentials;
pub mod discovery;
pub mod engine;
mod error;
pub mod fsx;
pub mod manifest;
pub mod model;
pub mod platform;
pub mod resolve;
pub mod restore;
pub mod seam;
pub mod secret;
pub mod setup;
pub mod skew;
pub mod store;
pub mod sync;
pub mod watch;

pub use capture::{Captured, capture};
pub use error::{Error, Result};
