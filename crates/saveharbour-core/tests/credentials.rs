//! Credentials and `[backend]` configuration.

use saveharbour_core::Error;
use saveharbour_core::config::*;
use saveharbour_core::credentials::*;
use saveharbour_core::fsx::Fsx;
use saveharbour_core::secret::Secret;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const REF: &str = "saveharbour/s3/default";

#[derive(Default)]
struct FakeKeyring {
    entries: Mutex<BTreeMap<String, String>>,
    broken: Mutex<bool>,
}

struct Handle(Arc<FakeKeyring>);

impl Handle {
    fn check(&self) -> Result<(), KeyringUnavailable> {
        match *self.0.broken.lock().unwrap() {
            true => Err(KeyringUnavailable("no Secret Service".into())),
            false => Ok(()),
        }
    }
}

impl Keyring for Handle {
    fn get(&self, name: &str) -> Result<Option<Secret<String>>, KeyringUnavailable> {
        self.check()?;
        Ok(self.0.entries.lock().unwrap().get(name).cloned().map(Secret::new))
    }
    fn set(&self, name: &str, value: &Secret<String>) -> Result<(), KeyringUnavailable> {
        self.check()?;
        self.0.entries.lock().unwrap().insert(name.into(), value.expose().clone());
        Ok(())
    }
    fn delete(&self, name: &str) -> Result<(), KeyringUnavailable> {
        self.check()?;
        self.0.entries.lock().unwrap().remove(name);
        Ok(())
    }
}

struct Fx {
    _dir: tempfile::TempDir,
    file: PathBuf,
    keyring: Arc<FakeKeyring>,
    store: CredentialStore,
}

impl Fx {
    fn new(broken: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cfg/credentials.toml");
        let keyring = Arc::new(FakeKeyring::default());
        *keyring.broken.lock().unwrap() = broken;
        let handle = Box::new(Handle(keyring.clone()));
        let store = CredentialStore::new(handle, file.clone(), Fsx::default());
        Self { _dir: dir, file, keyring, store }
    }
    fn write(&self, text: &str) {
        fs::create_dir_all(self.file.parent().unwrap()).unwrap();
        fs::write(&self.file, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&self.file, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }
}

fn s3(secret: &str) -> Credentials {
    Credentials::S3 { access_key_id: "AK".into(), secret_access_key: secret.to_owned().into() }
}

fn secret_of(c: &Credentials) -> &str {
    match c {
        Credentials::S3 { secret_access_key, .. } => secret_access_key.expose(),
        Credentials::Webdav { password, .. } => password.expose(),
    }
}

#[test]
fn keyring_comes_first_and_leaves_no_file() {
    let fx = Fx::new(false);
    assert_eq!(fx.store.store(REF, &s3("hunter2")).unwrap(), Source::Keyring);
    assert!(!fx.file.exists());
    fx.write(
        "[credentials.\"saveharbour/s3/default\"]\nkind = \"s3\"\naccess_key_id = \"AK\"\n\
         secret_access_key = \"stale\"\n",
    );
    let (c, source) = fx.store.resolve(REF).unwrap();
    assert_eq!((secret_of(&c), source), ("hunter2", Source::Keyring));
    // Storing again removes the plain-text copy.
    fx.store.store(REF, &s3("new")).unwrap();
    assert!(!fx.file.exists());
    assert!(fx.store.delete(REF).unwrap());
    assert!(matches!(fx.store.resolve(REF), Err(Error::CredentialsMissing(_))));
}

#[test]
fn file_is_the_fallback_and_says_so() {
    let fx = Fx::new(true);
    assert_eq!(fx.store.store(REF, &s3("hunter2")).unwrap(), Source::Fallback);
    let dav = Credentials::Webdav { user: "tom".into(), password: "pw\"\n".to_owned().into() };
    fx.store.store("dav", &dav).unwrap();
    let text = fs::read_to_string(&fx.file).unwrap();
    assert!(text.starts_with("fallback = true\n"), "{text}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&fx.file).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let (c, source) = fx.store.resolve(REF).unwrap();
    assert_eq!((secret_of(&c), source), ("hunter2", Source::Fallback));
    assert_eq!(secret_of(&fx.store.resolve("dav").unwrap().0), "pw\"\n");
    // A keyring that works but has no such entry falls through as well.
    *fx.keyring.broken.lock().unwrap() = false;
    assert_eq!(fx.store.resolve(REF).unwrap().1, Source::Fallback);
    // Moving one entry to the keyring keeps the other.
    assert_eq!(fx.store.store(REF, &s3("hunter2")).unwrap(), Source::Keyring);
    assert!(!fs::read_to_string(&fx.file).unwrap().contains("hunter2"));
    assert_eq!(fx.store.resolve("dav").unwrap().1, Source::Fallback);
    *fx.keyring.broken.lock().unwrap() = true;
    assert!(!fx.store.delete("dav").unwrap(), "the keyring could not be asked");
    assert!(!fx.file.exists());
}

#[test]
fn keyring_only_never_falls_back_to_the_file() {
    let fx = Fx::new(true);
    let e = fx.store.store_in_keyring(REF, &s3("hunter2")).unwrap_err();
    assert!(!fx.file.exists() && !e.to_string().contains("hunter2"), "{e}");
    // An old plain-text copy goes once the keyring has it.
    fx.store.store(REF, &s3("old")).unwrap();
    *fx.keyring.broken.lock().unwrap() = false;
    fx.store.store_in_keyring(REF, &s3("new")).unwrap();
    assert!(!fx.file.exists());
    let (c, source) = fx.store.resolve(REF).unwrap();
    assert_eq!((secret_of(&c), source), ("new", Source::Keyring));
}

#[test]
fn missing_credentials_are_explained() {
    for (broken, why) in [(true, "no Secret Service"), (false, "not in the OS keyring")] {
        let e = Fx::new(broken).store.resolve(REF).unwrap_err();
        assert_eq!(e.kind(), "credentials_missing");
        let text = e.to_string();
        for part in [REF, why, "credentials.toml"] {
            assert!(text.contains(part), "{text}");
        }
    }
}

#[cfg(unix)]
#[test]
fn a_file_others_can_read_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fx::new(true);
    fx.store.store(REF, &s3("hunter2")).unwrap();
    for mode in [0o640, 0o604, 0o620] {
        fs::set_permissions(&fx.file, fs::Permissions::from_mode(mode)).unwrap();
        let e = fx.store.resolve(REF).unwrap_err().to_string();
        assert!(e.contains("chmod 600"), "{e}");
    }
}

#[test]
fn secrets_stay_out_of_debug_and_errors() {
    let c = s3("hunter2");
    assert!(!format!("{c:?} {c:#?}").contains("hunter2"));
    let silent = |r: Result<(Credentials, Source), Error>| {
        let e = r.unwrap_err();
        assert!(!format!("{e} {e:?} {e:#?}").contains("hunter2"), "{e:?}");
    };
    let fx = Fx::new(true);
    for text in [
        "password = \"hunter2\" oops",
        "credentials = \"hunter2\"",
        "[credentials]\na = \"hunter2\"",
        "[credentials.a]\nkind = \"hunter2\"",
        "fallback = \"hunter2\"",
    ] {
        fx.write(text);
        silent(fx.store.resolve("a"));
    }
    // A secret pasted as a name is not repeated either.
    silent(fx.store.resolve("hunter2 pasted"));
    let fx = Fx::new(false);
    for text in ["hunter2", "{\"kind\":\"hunter2\"}", "{\"kind\":\"s3\",\"x\":\"hunter2\"}"] {
        fx.keyring.entries.lock().unwrap().insert("a".into(), text.into());
        silent(fx.store.resolve("a"));
    }
}

fn s3_config() -> BackendConfig {
    BackendConfig {
        kind: BackendKind::S3,
        endpoint: Some("https://s3.eu-west-2.amazonaws.com".into()),
        bucket: Some("tom-saves".into()),
        prefix: Some("saveharbour/".into()),
        region: Some("eu-west-2".into()),
        credential_ref: Some(REF.into()),
        ..Default::default()
    }
}

#[test]
fn config_round_trips() {
    let config = Config {
        games: BTreeMap::from([(
            "hades".into(),
            GameOverride {
                exclude: Some(true),
                paths: vec!["<home>/x".into()],
                ..Default::default()
            },
        )]),
        device: DeviceConfig { name: Some("Deck".into()) },
        manifest: ManifestConfig { rev: Some("abc".into()) },
        store: StoreConfig { path: Some("/x/store".into()) },
        backend: Some(s3_config()),
        desktop: DesktopConfig { sync_paused: true, ..Default::default() },
    };
    let text = toml::to_string(&config).unwrap();
    assert_eq!(toml::from_str::<Config>(&text).unwrap(), config);
    let text = toml::to_string(&Config::default()).unwrap();
    assert_eq!(toml::from_str::<Config>(&text).unwrap(), Config::default());
}

#[test]
fn saving_a_backend_keeps_the_rest_and_holds_no_secret() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    fs::write(&file, "# mine\n[sync]\nauto_on_exit = true # keep\n").unwrap();
    let mut config = Config::load(&file).unwrap();
    assert_eq!(config.backend, None);
    config.save_backend(&file, &Fsx::default(), s3_config()).unwrap();
    let desktop = DesktopConfig { auto_snapshot: false, ..Default::default() };
    config.save_desktop(&file, &Fsx::default(), desktop).unwrap();
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains("# mine") && text.contains("auto_on_exit = true # keep"), "{text}");
    assert!(text.contains("credential_ref") && !text.contains("secret"), "{text}");
    assert_eq!(Config::load(&file).unwrap(), config);
}

#[test]
fn bad_backend_settings_are_refused_without_repeating_them() {
    s3_config().validate().unwrap();
    BackendConfig::default().validate().unwrap();
    let mut bad = Vec::new();
    for endpoint in [
        "https://u:hunter2@host/",
        "https://host/?token=hunter2",
        "ftp://hunter2",
        "https://",
        "https://host/hunter2\nx",
    ] {
        bad.push(BackendConfig { endpoint: Some(endpoint.into()), ..s3_config() });
    }
    bad.push(BackendConfig { endpoint: None, ..s3_config() });
    bad.push(BackendConfig { bucket: None, ..s3_config() });
    bad.push(BackendConfig { bucket: Some("a/hunter2".into()), ..s3_config() });
    bad.push(BackendConfig { prefix: Some("../hunter2".into()), ..s3_config() });
    bad.push(BackendConfig { region: Some("hunter2,x=y".into()), ..s3_config() });
    bad.push(BackendConfig { credential_ref: Some("hunter2 x".into()), ..s3_config() });
    bad.push(BackendConfig { credential_ref: None, ..s3_config() });
    bad.push(toml::from_str("kind = \"local\"\nsecret_access_key = \"hunter2\"").unwrap());
    for c in bad {
        let e = c.validate().unwrap_err();
        assert!(matches!(e, Error::Invalid(_)), "{e:?}");
        assert!(!format!("{e} {e:?}").contains("hunter2"), "{e}");
    }
}

#[test]
fn a_bad_backend_does_not_break_loading_and_is_not_quoted() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    fs::write(&file, "[backend]\nkind = \"s3\"\npassword = \"hunter2\"\n").unwrap();
    let config = Config::load(&file).unwrap();
    assert!(!format!("{config:?}").contains("hunter2"));
    assert!(config.backend.unwrap().validate().is_err());
    fs::write(&file, "[backend]\npassword = \"hunter2\" oops\n").unwrap();
    let e = Config::load(&file).unwrap_err();
    assert!(!format!("{e} {e:?}").contains("hunter2"), "{e}");
}
