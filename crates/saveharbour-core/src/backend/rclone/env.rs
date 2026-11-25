//! What rclone is told: its executable, environment and remote.

use crate::config::{BackendConfig, BackendKind};
use crate::credentials::Credentials;
use crate::error::{Error, Result};
use crate::secret::Secret;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Name of the one remote.
pub(super) const REMOTE: &str = "saveharbour";

/// Passed on from our own environment; everything else is dropped, such as
/// `AWS_*`, proxies and the user's `RCLONE_*`. Without `HOME`, rclone also finds
/// no `~/.aws` or `.netrc`. On Windows, sockets need `SYSTEMROOT`.
const PASS_ON: &[&str] = &["TMPDIR", "TEMP", "TMP", "SYSTEMROOT"];

/// Flags, in their documented environment form.
const FLAGS: &[(&str, &str)] = &[
    ("RCLONE_LOG_LEVEL", "NOTICE"), // the level of the line with our port
    ("RCLONE_CONTIMEOUT", "15s"),
    ("RCLONE_TIMEOUT", "60s"),
    ("RCLONE_LOW_LEVEL_RETRIES", "3"), // the rest is RetryPolicy's
    // Without this a move onto a head of the same size (they all are) would be
    // skipped on servers that cannot set times.
    ("RCLONE_IGNORE_TIMES", "true"),
    // S3: the server's time, not the one rclone stored in metadata.
    ("RCLONE_USE_SERVER_MODTIME", "true"),
    // Byte bodies up to this size are buffered and sent as one PUT.
    ("RCLONE_STREAMING_UPLOAD_CUTOFF", "16Mi"),
];

/// Environment variables, some of them secret.
pub(super) type Vars = Vec<(String, Secret<String>)>;

/// The remote, as `RCLONE_CONFIG_*` variables. Nothing is written to disk.
pub(super) struct RemoteEnv {
    vars: Vars,
    /// WebDAV only. rclone wants it obscured, which it has to do itself.
    pub(super) clear_password: Option<Secret<String>>,
}

impl RemoteEnv {
    pub(super) fn new(config: &BackendConfig, credentials: &Credentials) -> Self {
        let mut vars = Vars::new();
        let mut set = |name: &str, value: &str| {
            vars.push((option(name), value.to_owned().into()));
        };
        let or =
            |v: &Option<String>, default: &str| v.clone().unwrap_or_else(|| default.to_owned());
        let endpoint = or(&config.endpoint, "");
        let clear_password = match credentials {
            Credentials::Webdav { user, password } => {
                set("TYPE", "webdav");
                set("URL", &endpoint);
                set("VENDOR", &or(&config.vendor, "other"));
                set("USER", user);
                Some(password.expose().clone().into())
            }
            Credentials::S3 { access_key_id, secret_access_key } => {
                set("TYPE", "s3");
                set("PROVIDER", &or(&config.provider, "Other"));
                set("ENDPOINT", &endpoint);
                if let Some(region) = &config.region {
                    set("REGION", region);
                }
                set("ENV_AUTH", "false");
                set("ACCESS_KEY_ID", access_key_id);
                set("SECRET_ACCESS_KEY", secret_access_key.expose());
                set("NO_CHECK_BUCKET", "true"); // never creates a bucket
                set("UPLOAD_CUTOFF", "5Gi"); // a single PUT up to S3's limit
                None
            }
        };
        debug_assert_eq!(credentials.kind(), config.kind);
        debug_assert_ne!(config.kind, BackendKind::Local);
        Self { vars, clear_password }
    }

    /// The whole environment of `rclone rcd`.
    pub(super) fn vars(
        &self,
        base: &[(String, OsString)],
        obscured: Option<&Secret<String>>,
        user: &Secret<String>,
        pass: &Secret<String>,
    ) -> Vec<(String, Secret<OsString>)> {
        let mut all: Vec<_> =
            base.iter().map(|(k, v)| (k.clone(), Secret::new(v.clone()))).collect();
        let mut set = |k: &str, v: &str| all.push((k.to_owned(), Secret::new(v.into())));
        FLAGS.iter().for_each(|(k, v)| set(k, v));
        // Not on the command line, which every user can see.
        set("RCLONE_RC_USER", user.expose());
        set("RCLONE_RC_PASS", pass.expose());
        self.vars.iter().for_each(|(k, v)| set(k, v.expose()));
        if let Some(p) = obscured {
            set(&option("PASS"), p.expose());
        }
        all
    }
}

fn option(name: &str) -> String {
    format!("RCLONE_CONFIG_{}_{name}", REMOTE.to_ascii_uppercase())
}

/// The harmless part of an environment.
pub(super) fn base(var: impl Fn(&str) -> Option<OsString>) -> Vec<(String, OsString)> {
    PASS_ON.iter().filter_map(|n| Some(((*n).to_owned(), var(n)?))).collect()
}

pub(super) fn find(var: impl Fn(&str) -> Option<OsString>) -> Result<PathBuf> {
    if let Some(bin) = var("RCLONE_BIN").filter(|b| !b.is_empty()) {
        let bin = PathBuf::from(bin);
        if executable(&bin) {
            return Ok(bin);
        }
        let msg = format!("RCLONE_BIN is {}, which is not a program", bin.display());
        return Err(Error::BackendUnavailable(msg));
    }
    let name = if cfg!(windows) { "rclone.exe" } else { "rclone" };
    std::env::split_paths(&var("PATH").unwrap_or_default())
        // A relative entry would mean "whatever folder we were started in".
        .filter(|d| d.is_absolute())
        .map(|d| d.join(name))
        .find(|p| executable(p))
        .ok_or_else(|| {
            Error::BackendUnavailable(
                "rclone was not found; install it, or set RCLONE_BIN to its path".into(),
            )
        })
}

fn executable(path: &Path) -> bool {
    let Ok(m) = path.metadata() else { return false };
    #[cfg(unix)]
    if std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o111 == 0 {
        return false;
    }
    m.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn lookup<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        |n| vars.iter().find(|(k, _)| *k == n).map(|(_, v)| v.into())
    }

    fn vars_of(config: &BackendConfig, credentials: &Credentials) -> BTreeMap<String, String> {
        let env = RemoteEnv::new(config, credentials);
        let base = base(lookup(&[
            ("TMPDIR", "/tmp"),
            ("HOME", "/home/x"),
            ("AWS_SECRET_ACCESS_KEY", "leak"),
            ("RCLONE_CONFIG", "/leak"),
            ("HTTPS_PROXY", "http://leak"),
        ]));
        let obscured = env.clear_password.as_ref().map(|_| Secret::new("OBSCURED".to_owned()));
        let (user, pass) = ("u".to_owned().into(), "p".to_owned().into());
        env.vars(&base, obscured.as_ref(), &user, &pass)
            .into_iter()
            .map(|(k, v)| (k, v.expose().to_str().unwrap().to_owned()))
            .collect()
    }

    #[test]
    fn s3_is_configured_by_environment_only() {
        let config = BackendConfig {
            kind: BackendKind::S3,
            endpoint: Some("https://s3.example".into()),
            region: Some("eu-west-2".into()),
            ..Default::default()
        };
        let credentials = Credentials::S3 {
            access_key_id: "AK".into(),
            secret_access_key: "SK".to_owned().into(),
        };
        let v = vars_of(&config, &credentials);
        assert_eq!(v["RCLONE_CONFIG_SAVEHARBOUR_TYPE"], "s3");
        assert_eq!(v["RCLONE_CONFIG_SAVEHARBOUR_SECRET_ACCESS_KEY"], "SK");
        assert_eq!(v["RCLONE_CONFIG_SAVEHARBOUR_REGION"], "eu-west-2");
        assert_eq!((&*v["RCLONE_RC_USER"], &*v["RCLONE_RC_PASS"]), ("u", "p"));
        assert_eq!(v["RCLONE_IGNORE_TIMES"], "true");
        assert_eq!(v["TMPDIR"], "/tmp");
        assert!(!v.contains_key("HOME") && !v.contains_key("RCLONE_CONFIG"));
        assert!(v.values().all(|v| !v.contains("leak")));
    }

    #[test]
    fn webdav_password_is_only_passed_obscured() {
        let config = BackendConfig {
            kind: BackendKind::Webdav,
            endpoint: Some("https://dav.example".into()),
            ..Default::default()
        };
        let credentials =
            Credentials::Webdav { user: "tom".into(), password: "clear".to_owned().into() };
        let v = vars_of(&config, &credentials);
        assert_eq!(v["RCLONE_CONFIG_SAVEHARBOUR_PASS"], "OBSCURED");
        assert_eq!(v["RCLONE_CONFIG_SAVEHARBOUR_VENDOR"], "other");
        assert!(v.values().all(|v| !v.contains("clear")));
    }

    #[test]
    fn rclone_is_found_or_reported_missing() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join(if cfg!(windows) { "rclone.exe" } else { "rclone" });
        let path = dir.path().to_str().unwrap();
        let missing =
            |vars: &[(&str, &str)]| matches!(find(lookup(vars)), Err(Error::BackendUnavailable(_)));
        assert!(missing(&[]) && missing(&[("PATH", path)]) && missing(&[("PATH", "")]));
        std::fs::write(&bin, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert!(missing(&[("PATH", path)]), "not executable");
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(find(lookup(&[("PATH", path)])).unwrap(), bin);
        assert_eq!(find(lookup(&[("RCLONE_BIN", bin.to_str().unwrap())])).unwrap(), bin);
        // A wrong RCLONE_BIN is not silently replaced by another rclone.
        assert!(missing(&[("RCLONE_BIN", "/nonexistent/rclone"), ("PATH", path)]));
    }
}
