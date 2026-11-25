//! Upload order: everything a head refers to, then the head.

use super::{Body, Key, StorageBackend};
use crate::error::Result;

/// One snapshot on its way to a backend.
#[derive(Debug)]
pub struct Upload<'a> {
    /// Immutable objects, in order: blobs, then the snapshot manifest.
    pub objects: Vec<(Key, Body<'a>)>,
    /// The device's head. Written last, so that a snapshot becomes visible only
    /// once it is complete.
    pub head: (Key, Body<'a>),
}

/// What an upload did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UploadReport {
    /// Objects uploaded.
    pub uploaded: usize,
    /// Objects that were already there.
    pub skipped: usize,
}

impl Upload<'_> {
    /// Run, stopping at the first error. Running it again resumes: objects that
    /// made it are complete (`put` is atomic) and are skipped, never overwritten
    /// (S8). Sizes are not compared, as another device may have compressed the
    /// same content differently.
    pub fn run(&self, backend: &dyn StorageBackend) -> Result<UploadReport> {
        let mut report = UploadReport::default();
        for (key, body) in &self.objects {
            if backend.stat(key)?.is_some() {
                report.skipped += 1;
            } else {
                backend.put(key, *body)?;
                report.uploaded += 1;
            }
        }
        backend.put(&self.head.0, self.head.1)?;
        Ok(report)
    }
}
