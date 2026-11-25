//! Credentials for remote backends (§9): OS keyring first, then a 0600
//! `credentials.toml`, else an error that says what to do.

use crate::config::BackendKind;
use crate::error::{Error, IoExt, Result};
use crate::fsx::Fsx;
use crate::seam::Site;
use crate::secret::Secret;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// What a backend needs to log in.
#[derive(Debug)]
pub enum Credentials {
    /// WebDAV basic auth.
    Webdav {
        /// User name.
        user: String,
        /// Password or app password.
        password: Secret<String>,
    },
    /// S3 access key.
    S3 {
        /// Access key id.
        access_key_id: String,
        /// Secret access key.
        secret_access_key: Secret<String>,
    },
}

impl Credentials {
    /// The kind of backend these are for.
    pub fn kind(&self) -> BackendKind {
        match self {
            Self::Webdav { .. } => BackendKind::Webdav,
            Self::S3 { .. } => BackendKind::S3,
        }
    }

    fn to_raw(&self) -> Raw {
        match self {
            Self::Webdav { user, password } => {
                Raw::Webdav { user: user.clone(), password: password.expose().clone() }
            }
            Self::S3 { access_key_id, secret_access_key } => Raw::S3 {
                access_key_id: access_key_id.clone(),
                secret_access_key: secret_access_key.expose().clone(),
            },
        }
    }
}

/// Stored form. No `Debug`: it holds bare secrets.
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Raw {
    Webdav { user: String, password: String },
    S3 { access_key_id: String, secret_access_key: String },
}

impl From<Raw> for Credentials {
    fn from(r: Raw) -> Self {
        match r {
            Raw::Webdav { user, password } => Self::Webdav { user, password: password.into() },
            Raw::S3 { access_key_id, secret_access_key } => {
                Self::S3 { access_key_id, secret_access_key: secret_access_key.into() }
            }
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct CredentialFile {
    /// Marks the file as the fallback it is; the UI warns about it.
    #[serde(default)]
    fallback: bool,
    #[serde(default)]
    credentials: BTreeMap<String, Raw>,
}

/// Why a keyring could not be used. Never contains a secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyringUnavailable(pub String);

/// An OS keyring.
pub trait Keyring: Send + Sync {
    /// Read an entry; `None` if there is none.
    fn get(&self, name: &str) -> std::result::Result<Option<Secret<String>>, KeyringUnavailable>;
    /// Create or replace an entry.
    fn set(
        &self,
        name: &str,
        value: &Secret<String>,
    ) -> std::result::Result<(), KeyringUnavailable>;
    /// Remove an entry; a missing one is not an error.
    fn delete(&self, name: &str) -> std::result::Result<(), KeyringUnavailable>;
}

/// Keyring of the operating system. Always unavailable in builds without the
/// `keyring` feature.
#[derive(Debug, Default)]
pub struct OsKeyring;

#[cfg(all(feature = "keyring", any(windows, all(unix, not(target_os = "macos")))))]
impl OsKeyring {
    fn entry(name: &str) -> std::result::Result<keyring::Entry, KeyringUnavailable> {
        keyring::Entry::new("saveharbour", name).map_err(|e| unavailable(&e))
    }
}

/// By variant: some of keyring's errors carry the stored bytes.
#[cfg(all(feature = "keyring", any(windows, all(unix, not(target_os = "macos")))))]
fn unavailable(e: &keyring::Error) -> KeyringUnavailable {
    use keyring::Error as E;
    KeyringUnavailable(match e {
        E::PlatformFailure(e) | E::NoStorageAccess(e) => e.to_string(),
        E::BadEncoding(_) => "the entry is not text".into(),
        E::TooLong(..) => "the entry is too long".into(),
        E::Ambiguous(_) => "several entries match".into(),
        _ => "the keyring refused the request".into(),
    })
}

#[cfg(all(feature = "keyring", any(windows, all(unix, not(target_os = "macos")))))]
impl Keyring for OsKeyring {
    fn get(&self, name: &str) -> std::result::Result<Option<Secret<String>>, KeyringUnavailable> {
        match Self::entry(name)?.get_password() {
            Ok(v) => Ok(Some(v.into())),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(unavailable(&e)),
        }
    }

    fn set(
        &self,
        name: &str,
        value: &Secret<String>,
    ) -> std::result::Result<(), KeyringUnavailable> {
        Self::entry(name)?.set_password(value.expose()).map_err(|e| unavailable(&e))
    }

    fn delete(&self, name: &str) -> std::result::Result<(), KeyringUnavailable> {
        match Self::entry(name)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(unavailable(&e)),
        }
    }
}

#[cfg(not(all(feature = "keyring", any(windows, all(unix, not(target_os = "macos"))))))]
impl Keyring for OsKeyring {
    fn get(&self, _: &str) -> std::result::Result<Option<Secret<String>>, KeyringUnavailable> {
        Err(KeyringUnavailable("not supported by this build".into()))
    }

    fn set(&self, _: &str, _: &Secret<String>) -> std::result::Result<(), KeyringUnavailable> {
        Err(KeyringUnavailable("not supported by this build".into()))
    }

    fn delete(&self, _: &str) -> std::result::Result<(), KeyringUnavailable> {
        Err(KeyringUnavailable("not supported by this build".into()))
    }
}

/// Where credentials were found or put.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// The OS keyring.
    Keyring,
    /// `credentials.toml`, unencrypted. The UI must say so.
    Fallback,
}

/// Credentials by reference.
pub struct CredentialStore {
    keyring: Box<dyn Keyring>,
    file: PathBuf,
    fsx: Fsx,
}

impl CredentialStore {
    /// `file` is the fallback `credentials.toml`.
    pub fn new(keyring: Box<dyn Keyring>, file: PathBuf, fsx: Fsx) -> Self {
        Self { keyring, file, fsx }
    }

    /// Whether the keyring answers. Looks for an entry that need not exist.
    pub fn check_keyring(&self) -> std::result::Result<(), KeyringUnavailable> {
        self.keyring.get("saveharbour/doctor").map(drop)
    }

    /// Where secrets go if the keyring cannot be used.
    pub fn fallback_file(&self) -> &Path {
        &self.file
    }

    /// Find credentials: keyring, then file, then [`Error::CredentialsMissing`].
    pub fn resolve(&self, name: &str) -> Result<(Credentials, Source)> {
        check_ref(name)?;
        let trouble = match self.keyring.get(name) {
            Ok(Some(text)) => {
                // serde's message may quote the value.
                let raw: Raw = serde_json::from_str(text.expose())
                    .map_err(|_| Error::parse(format!("keyring entry {name}"), "malformed"))?;
                return Ok((raw.into(), Source::Keyring));
            }
            Ok(None) => "it is not in the OS keyring".to_owned(),
            Err(e) => format!("the OS keyring cannot be used ({})", e.0),
        };
        match self.load()?.credentials.remove(name) {
            Some(raw) => Ok((raw.into(), Source::Fallback)),
            None => Err(Error::CredentialsMissing(format!(
                "{name}: {trouble}, and {} has no such entry; set up the backend again",
                self.file.display()
            ))),
        }
    }

    /// Store credentials, in the file if the keyring cannot be used.
    ///
    /// If a keyring that already holds an entry is unreachable just now, that
    /// older entry wins again once it is back: [`Self::resolve`] asks it first.
    pub fn store(&self, name: &str, value: &Credentials) -> Result<Source> {
        check_ref(name)?;
        let raw = value.to_raw();
        let text = serde_json::to_string(&raw).map_err(|_| Error::parse(name, "encoding"))?;
        if self.keyring.set(name, &text.into()).is_ok() {
            // Do not leave a plain-text copy behind.
            self.remove_from_file(name)?;
            return Ok(Source::Keyring);
        }
        let mut file = self.load()?;
        file.credentials.insert(name.to_owned(), raw);
        self.save(file)?;
        Ok(Source::Fallback)
    }

    /// Store credentials in the keyring or not at all.
    pub fn store_in_keyring(&self, name: &str, value: &Credentials) -> Result<()> {
        check_ref(name)?;
        let text =
            serde_json::to_string(&value.to_raw()).map_err(|_| Error::parse(name, "encoding"))?;
        self.keyring.set(name, &text.into()).map_err(|e| {
            Error::Invalid(format!("the OS keyring cannot be used ({}); nothing was saved", e.0))
        })?;
        // Do not leave a plain-text copy behind.
        self.remove_from_file(name)
    }

    /// Forget credentials in both places. Returns false if the keyring could not
    /// be asked, and so may still hold a copy.
    pub fn delete(&self, name: &str) -> Result<bool> {
        check_ref(name)?;
        let cleared = self.keyring.delete(name).is_ok();
        self.remove_from_file(name)?;
        Ok(cleared)
    }

    fn remove_from_file(&self, name: &str) -> Result<()> {
        let mut file = self.load()?;
        match file.credentials.remove(name) {
            None => Ok(()),
            Some(_) if file.credentials.is_empty() => {
                self.fsx.remove_file(Site::Credentials, &self.file)
            }
            Some(_) => self.save(file),
        }
    }

    fn load(&self) -> Result<CredentialFile> {
        let text = match std::fs::read_to_string(&self.file) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(CredentialFile::default()),
            r => r.at(&self.file)?,
        };
        check_private(&self.file)?;
        // toml's message quotes the file.
        toml::from_str(&text)
            .map_err(|_| Error::parse(self.file.display().to_string(), "malformed"))
    }

    fn save(&self, mut file: CredentialFile) -> Result<()> {
        file.fallback = true;
        let text = toml::to_string(&file).map_err(|_| Error::parse("credentials", "encoding"))?;
        self.fsx.write_private(Site::Credentials, &self.file, text.as_bytes())
    }
}

#[cfg(unix)]
fn check_private(path: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let mode = std::fs::metadata(path).at(path)?.mode();
    if mode & 0o077 != 0 {
        return Err(Error::Invalid(format!(
            "{} can be read by other users; run `chmod 600` on it",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(not(unix))]
#[allow(clippy::unnecessary_wraps)]
fn check_private(_: &Path) -> Result<()> {
    Ok(())
}

/// Name for credentials of this server. Another server gets another name, so a
/// password is never sent to one it was not entered for.
pub fn default_ref(kind: BackendKind, endpoint: &str) -> String {
    let kind = match kind {
        BackendKind::Local => "local",
        BackendKind::Webdav => "webdav",
        BackendKind::S3 => "s3",
    };
    let server = blake3::hash(endpoint.trim_end_matches('/').as_bytes()).to_hex();
    format!("saveharbour/{kind}/{}", &server[..16])
}

/// Check the name of a set of credentials, e.g. `saveharbour/s3/default`.
pub(crate) fn check_ref(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 128
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"/-_.".contains(&b));
    // Not repeated: someone may have pasted the secret itself.
    if ok { Ok(()) } else { Err(Error::Invalid("credential_ref is not a valid name".into())) }
}
