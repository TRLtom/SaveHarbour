//! The settings screen: `[backend]` and `[desktop]` in `config.toml`, credentials
//! in the OS keyring and nowhere else.

use saveharbour_core::config::{BackendConfig, BackendKind, Config, DesktopConfig};
use saveharbour_core::credentials::{CredentialStore, Credentials, OsKeyring, Source};
use saveharbour_core::fsx::Fsx;
use saveharbour_core::model::new_ulid;
use saveharbour_core::setup::Setup;
use saveharbour_core::{Error, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Names of entries this app made, and may remove.
const OURS: &str = "saveharbour/desktop/";

/// The usual place: the keyring, with the file next to `config.toml` that other
/// front ends may have written.
pub fn credentials(setup: &Setup) -> CredentialStore {
    let file = setup.config_path.with_file_name("credentials.toml");
    CredentialStore::new(Box::new(OsKeyring), file, Fsx::default())
}

/// What the form sends. No `Debug`: it carries a secret.
#[derive(Deserialize)]
pub struct Form {
    kind: BackendKind,
    #[serde(default)]
    endpoint: String,
    #[serde(default)]
    bucket: String,
    #[serde(default)]
    prefix: String,
    #[serde(default)]
    region: String,
    #[serde(default)]
    provider: String,
    #[serde(default)]
    vendor: String,
    /// User name or access key id.
    #[serde(default)]
    user: String,
    /// Password or secret key; empty keeps what is stored.
    #[serde(default)]
    secret: String,
}

/// What the form shows. Never a secret, nor the user name.
#[derive(Debug, Serialize)]
pub struct Shown {
    kind: BackendKind,
    endpoint: Option<String>,
    bucket: Option<String>,
    prefix: Option<String>,
    region: Option<String>,
    provider: Option<String>,
    vendor: Option<String>,
    /// Where the credentials are, if there are any.
    credentials: Option<Source>,
    desktop: DesktopConfig,
    autostart: Option<bool>,
}

/// Current settings. Asks the keyring, which may take a while.
pub fn show(config: &Config, store: &CredentialStore, autostart: Option<bool>) -> Shown {
    let b = config.backend.clone().unwrap_or_default();
    let found = b.credential_ref.as_deref().and_then(|r| store.resolve(r).ok());
    Shown {
        kind: b.kind,
        endpoint: b.endpoint,
        bucket: b.bucket,
        prefix: b.prefix,
        region: b.region,
        provider: b.provider,
        vendor: b.vendor,
        credentials: found.map(|(_, source)| source),
        desktop: config.desktop.clone(),
        autostart,
    }
}

/// Save the backend. The credentials go first, under a new name if they are for
/// another server, so the old pair stays intact whatever fails.
pub fn save(config: &mut Config, path: &Path, store: &CredentialStore, form: Form) -> Result<()> {
    let old = config.backend.clone().unwrap_or_default();
    let given = |s: String| Some(s.trim().to_owned()).filter(|s| !s.is_empty());
    let mut new = BackendConfig {
        kind: form.kind,
        endpoint: given(form.endpoint),
        bucket: given(form.bucket),
        prefix: given(form.prefix),
        region: given(form.region),
        provider: given(form.provider),
        vendor: given(form.vendor),
        ..BackendConfig::default()
    };
    let same_server = old.kind == new.kind && old.endpoint == new.endpoint;
    if new.kind != BackendKind::Local {
        let keep = old.credential_ref.clone().filter(|_| same_server);
        let name = keep.unwrap_or_else(|| format!("{OURS}{}", new_ulid()));
        new.credential_ref = Some(name.clone());
        new.validate()?;
        if !form.secret.is_empty() {
            let user = form.user.trim().to_owned();
            if user.is_empty() {
                return Err(Error::Invalid("enter the user name or access key as well".into()));
            }
            let value = match new.kind {
                BackendKind::S3 => {
                    Credentials::S3 { access_key_id: user, secret_access_key: form.secret.into() }
                }
                _ => Credentials::Webdav { user, password: form.secret.into() },
            };
            store.store_in_keyring(&name, &value)?;
        } else if !same_server {
            // A password is never sent to a server it was not entered for.
            return Err(Error::Invalid("enter the credentials for this server".into()));
        } else if !form.user.trim().is_empty() {
            return Err(Error::Invalid("enter the password or secret key as well".into()));
        } else {
            store.resolve(&name)?;
        }
    }
    config.save_backend(path, &Fsx::default(), new.clone())?;
    match old.credential_ref {
        // Best effort: what is left behind is in the keyring.
        Some(r) if r.starts_with(OURS) && new.credential_ref.as_ref() != Some(&r) => {
            let _ = store.delete(&r);
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use saveharbour_core::credentials::{Keyring, KeyringUnavailable};
    use saveharbour_core::secret::Secret;
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::result::Result as StdResult;
    use std::sync::{Arc, Mutex};

    #[derive(Default, Clone)]
    struct Fake(Arc<Mutex<Option<BTreeMap<String, String>>>>);

    impl Keyring for Fake {
        fn get(&self, name: &str) -> StdResult<Option<Secret<String>>, KeyringUnavailable> {
            let all = self.0.lock().unwrap();
            let all = all.as_ref().ok_or(KeyringUnavailable("locked".into()))?;
            Ok(all.get(name).cloned().map(Secret::new))
        }
        fn set(&self, name: &str, v: &Secret<String>) -> StdResult<(), KeyringUnavailable> {
            let mut all = self.0.lock().unwrap();
            let all = all.as_mut().ok_or(KeyringUnavailable("locked".into()))?;
            all.insert(name.into(), v.expose().clone());
            Ok(())
        }
        fn delete(&self, name: &str) -> StdResult<(), KeyringUnavailable> {
            let mut all = self.0.lock().unwrap();
            all.as_mut().ok_or(KeyringUnavailable("locked".into()))?.remove(name);
            Ok(())
        }
    }

    struct Fx {
        dir: tempfile::TempDir,
        keyring: Fake,
        store: CredentialStore,
        config: Config,
    }

    impl Fx {
        fn new(available: bool) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let keyring = Fake(Arc::new(Mutex::new(available.then(BTreeMap::new))));
            let file = dir.path().join("credentials.toml");
            let store = CredentialStore::new(Box::new(keyring.clone()), file, Fsx::default());
            Self { dir, keyring, store, config: Config::default() }
        }
        fn path(&self) -> PathBuf {
            self.dir.path().join("config.toml")
        }
        fn save(&mut self, form: serde_json::Value) -> Result<()> {
            let form = serde_json::from_value(form).unwrap();
            let path = self.path();
            save(&mut self.config, &path, &self.store, form)
        }
        fn entries(&self) -> Vec<(String, String)> {
            self.keyring.0.lock().unwrap().clone().unwrap_or_default().into_iter().collect()
        }
        /// Nothing on disk may hold the secret.
        fn assert_clean(&self) {
            for e in std::fs::read_dir(self.dir.path()).unwrap().flatten() {
                let text = std::fs::read_to_string(e.path()).unwrap();
                assert!(!text.contains("hunter2"), "{:?}", e.path());
            }
        }
    }

    fn s3(endpoint: &str, secret: &str) -> serde_json::Value {
        let user = if secret.is_empty() { "" } else { "AK" };
        json!({ "kind": "s3", "endpoint": endpoint, "bucket": "saves", "prefix": " deck ",
            "user": user, "secret": secret })
    }

    #[test]
    fn credentials_go_to_the_keyring_only() {
        let mut fx = Fx::new(true);
        fx.save(s3("https://one.example", "hunter2")).unwrap();
        assert!(fx.entries()[0].1.contains("hunter2"));
        fx.assert_clean();
        let shown = show(&fx.config, &fx.store, None);
        assert_eq!(shown.credentials, Some(Source::Keyring));
        let text = serde_json::to_string(&shown).unwrap();
        assert!(!text.contains("hunter2") && !text.contains("AK"), "{text}");
        assert_eq!(Config::load(&fx.path()).unwrap().backend.unwrap().prefix.unwrap(), "deck");
    }

    #[test]
    fn without_a_keyring_nothing_is_saved() {
        let mut fx = Fx::new(false);
        let e = fx.save(s3("https://one.example", "hunter2")).unwrap_err();
        assert!(e.to_string().contains("keyring") && !e.to_string().contains("hunter2"), "{e}");
        assert!(!fx.path().exists() && fx.config.backend.is_none());
        fx.assert_clean();
    }

    #[test]
    fn stored_credentials_are_kept_for_the_same_server_only() {
        let mut fx = Fx::new(true);
        fx.save(s3("https://one.example", "hunter2")).unwrap();
        let before = fx.entries();
        fx.save(s3("https://one.example", "")).unwrap();
        assert_eq!(fx.entries(), before);
        let config = fx.config.clone();
        assert!(fx.save(s3("https://evil.example", "")).is_err());
        assert_eq!((&fx.config, fx.entries()), (&config, before.clone()));
        // Another server: a new entry, and the old one is gone.
        fx.save(s3("https://two.example", "hunter3")).unwrap();
        let after = fx.entries();
        assert!(after.len() == 1 && after[0].0 != before[0].0 && after[0].1.contains("hunter3"));
        fx.save(json!({ "kind": "local" })).unwrap();
        assert!(fx.entries().is_empty());
    }

    #[test]
    fn bad_forms_change_nothing() {
        let mut fx = Fx::new(true);
        for form in [
            s3("ftp://x", "hunter2"),
            s3("https://u:hunter2@x", "hunter2"),
            json!({ "kind": "s3", "endpoint": "https://x", "bucket": "", "user": "a", "secret": "b" }),
            json!({ "kind": "webdav", "endpoint": "https://x", "secret": "hunter2" }),
            json!({ "kind": "webdav", "endpoint": "https://x" }),
        ] {
            let e = fx.save(form).unwrap_err().to_string();
            assert!(!e.contains("hunter2"), "{e}");
        }
        assert!(fx.entries().is_empty() && !fx.path().exists());
    }
}
