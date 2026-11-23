use crate::model::{Os, PathEnv};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Windows known folders.
#[derive(Debug, Clone)]
#[allow(missing_docs)]
pub struct WinDirs {
    pub app_data: PathBuf,
    pub local_app_data: PathBuf,
    pub local_app_data_low: PathBuf,
    pub documents: PathBuf,
    pub public: PathBuf,
    pub program_data: PathBuf,
    pub windows: PathBuf,
    pub program_files_x86: PathBuf,
}

/// The machine and user the engine runs for. Built from the real system by
/// [`Host::detect`], or by hand in tests.
#[derive(Debug, Clone)]
pub struct Host {
    /// Operating system.
    pub os: Os,
    /// Home directory.
    pub home: PathBuf,
    /// Login name.
    pub user: String,
    /// `$XDG_DATA_HOME`.
    pub xdg_data: PathBuf,
    /// `$XDG_CONFIG_HOME`.
    pub xdg_config: PathBuf,
    /// Present on Windows only.
    pub win: Option<WinDirs>,
}

impl Host {
    /// Detect the current host. `None` if there is no home directory.
    pub fn detect() -> Option<Self> {
        let home = dirs::home_dir()?;
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let user = env("USER").or_else(|| env("USERNAME")).unwrap_or_default();
        let env_dir = |k: &str, d: &str| PathBuf::from(env(k).unwrap_or_else(|| d.to_owned()));
        // `dirs` uses SHGetKnownFolderPath, so OneDrive redirection is honoured.
        let win = cfg!(windows).then(|| WinDirs {
            app_data: dirs::config_dir().unwrap_or_else(|| home.join("AppData/Roaming")),
            local_app_data: dirs::data_local_dir().unwrap_or_else(|| home.join("AppData/Local")),
            local_app_data_low: home.join("AppData").join("LocalLow"),
            documents: dirs::document_dir().unwrap_or_else(|| home.join("Documents")),
            public: dirs::public_dir().unwrap_or_else(|| env_dir("PUBLIC", "C:\\Users\\Public")),
            program_data: env_dir("ProgramData", "C:\\ProgramData"),
            windows: env_dir("SystemRoot", "C:\\Windows"),
            program_files_x86: env_dir("ProgramFiles(x86)", "C:\\Program Files (x86)"),
        });
        Some(Self {
            os: if cfg!(windows) { Os::Windows } else { Os::Linux },
            user,
            xdg_data: dirs::data_dir().unwrap_or_else(|| home.join(".local/share")),
            xdg_config: dirs::config_dir().unwrap_or_else(|| home.join(".config")),
            win,
            home,
        })
    }

    /// Placeholders for games that run natively on this host.
    pub fn native_env(&self) -> PathEnv {
        let mut dirs = BTreeMap::from([("home".to_owned(), self.home.clone())]);
        match &self.win {
            Some(w) => {
                for (k, d) in [
                    ("winAppData", &w.app_data),
                    ("winLocalAppData", &w.local_app_data),
                    ("winLocalAppDataLow", &w.local_app_data_low),
                    ("winDocuments", &w.documents),
                    ("winPublic", &w.public),
                    ("winProgramData", &w.program_data),
                    ("winDir", &w.windows),
                ] {
                    dirs.insert(k.to_owned(), d.clone());
                }
                for c in 'A'..='Z' {
                    dirs.insert(format!("drive{c}"), PathBuf::from(format!("{c}:\\")));
                }
            }
            None => {
                dirs.insert("xdgData".to_owned(), self.xdg_data.clone());
                dirs.insert("xdgConfig".to_owned(), self.xdg_config.clone());
                dirs.insert("abs".to_owned(), PathBuf::from("/"));
            }
        }
        PathEnv { os: self.os, dirs, values: self.values(&self.user) }
    }

    /// Placeholders for a Windows game inside a Wine/Proton prefix (the
    /// directory that contains `drive_c`).
    pub fn prefix_env(&self, prefix: &Path) -> PathEnv {
        let c = prefix.join("drive_c");
        let user = prefix_user(&c.join("users"), &self.user);
        let home = c.join("users").join(&user);
        let first = |modern: &str, legacy: &str| {
            let (m, l) = (home.join(modern), home.join(legacy));
            if !m.exists() && l.exists() { l } else { m }
        };
        let dirs = [
            ("home", home.clone()),
            ("winAppData", first("AppData/Roaming", "Application Data")),
            ("winLocalAppData", first("AppData/Local", "Local Settings/Application Data")),
            ("winLocalAppDataLow", home.join("AppData/LocalLow")),
            ("winDocuments", first("Documents", "My Documents")),
            ("winPublic", c.join("users/Public")),
            ("winProgramData", c.join("ProgramData")),
            ("winDir", c.join("windows")),
        ];
        PathEnv {
            os: Os::Windows,
            dirs: dirs.into_iter().map(|(k, d)| (k.to_owned(), d)).collect(),
            values: self.values(&user),
        }
    }

    fn values(&self, user: &str) -> BTreeMap<String, String> {
        match user {
            "" => BTreeMap::new(),
            u => BTreeMap::from([("osUserName".to_owned(), u.to_owned())]),
        }
    }
}

fn prefix_user(users: &Path, login: &str) -> String {
    let mut names: Vec<String> = std::fs::read_dir(users)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !n.eq_ignore_ascii_case("public"))
        .collect();
    names.sort();
    for want in ["steamuser", login] {
        if names.iter().any(|n| n == want) {
            return want.to_owned();
        }
    }
    match names.as_slice() {
        [only] => only.clone(),
        _ => "steamuser".to_owned(),
    }
}
