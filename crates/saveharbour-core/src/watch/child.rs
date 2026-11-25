//! Looking for games in a short-lived child process: parsing the whole manifest
//! takes hundreds of megabytes, which a resident process would never give back
//! (FR-20).

use super::{Listed, Listing};
use crate::error::{Error, Result};
use crate::model::SaveSet;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::process::{Command, Stdio};

/// What the child prints on stdout.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Found {
    /// Games.
    pub listing: Listing,
    /// Manifest used.
    pub manifest_rev: Option<String>,
}

/// Run this same program with `args` and read [`Found`] from it. On failure it
/// prints `{"error":{"message":…}}` and exits with an error code.
pub fn discover_in_child(args: &[OsString]) -> Result<Found> {
    let failed = |e: &dyn std::fmt::Display| Error::Invalid(format!("looking for games: {e}"));
    // Still names this program after an update has replaced the file.
    let exe = match cfg!(target_os = "linux") {
        true => "/proc/self/exe".into(),
        false => std::env::current_exe().map_err(|e| failed(&e))?,
    };
    let mut cmd = Command::new(exe);
    cmd.args(args).stdin(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, CREATE_NO_WINDOW);
    }
    let out = cmd.output().map_err(|e| failed(&e))?;
    if !out.status.success() {
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
        let why = v["error"]["message"].as_str().map(str::to_owned);
        return Err(failed(&why.unwrap_or_else(|| out.status.to_string())));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| failed(&e))
}

impl Listing {
    /// The install a user means: by id or title, and launcher if several.
    /// Excluded games are refused.
    pub fn find(&self, want: &str, source: Option<&str>) -> Result<&Listed> {
        let mut hits: Vec<&Listed> = self
            .installs
            .iter()
            .filter(|c| c.set.game_id == want || c.set.title.eq_ignore_ascii_case(want))
            .filter(|c| source.is_none_or(|s| s == c.set.launcher.name()))
            .collect();
        if hits.len() > 1 && hits.iter().any(|c| c.present) {
            hits.retain(|c| c.present);
        }
        let hit = match hits.as_slice() {
            [one] => *one,
            [] => {
                let hint = self.warnings.join("; ");
                return Err(Error::NotFound(format!("game {want:?}. {hint}")));
            }
            many => {
                let names: Vec<_> = many
                    .iter()
                    .map(|c| format!("{} ({})", c.set.game_id, c.set.launcher.name()))
                    .collect();
                let msg = format!("several matches, choose with --source: {}", names.join(", "));
                return Err(Error::Invalid(msg));
            }
        };
        if hit.excluded {
            let why = if hit.steam_cloud { " (Steam Cloud syncs it)" } else { "" };
            let id = &hit.set.game_id;
            return Err(Error::Invalid(format!(
                "{id} is excluded{why}; use `override include {id}`"
            )));
        }
        Ok(hit)
    }

    /// Games to sync. Of several installs those with saves; if that leaves more
    /// than one, sync refuses to guess.
    pub fn to_sync(&self) -> Vec<SaveSet> {
        let games = || self.installs.iter().filter(|o| !o.excluded);
        let present = |id: &str| games().any(|o| o.set.game_id == id && o.present);
        games().filter(|o| o.present || !present(&o.set.game_id)).map(|o| o.set.clone()).collect()
    }
}
