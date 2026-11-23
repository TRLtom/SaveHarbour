//! Launcher discovery and resolving against fixture directory trees.

use saveharbour_core::config::{Config, GameOverride, new_custom_id};
use saveharbour_core::discovery::{Candidate, Discovery, discover};
use saveharbour_core::fsx::Fsx;
use saveharbour_core::manifest::Manifest;
use saveharbour_core::model::{Launcher, Os};
use saveharbour_core::platform::{Host, WinDirs};
use saveharbour_core::{Error, resolve};
use std::fs;
use std::path::{Path, PathBuf};

struct Fx {
    dir: tempfile::TempDir,
    config: Config,
}

impl Fx {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self { dir, config: Config::default() }
    }
    fn home(&self) -> PathBuf {
        // Canonical, because Steam roots are canonicalised during discovery.
        self.dir.path().canonicalize().unwrap()
    }
    fn put(&self, rel: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let p = self.home().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, content).unwrap();
        p
    }
    fn linux(&self) -> Host {
        let home = self.home();
        Host {
            os: Os::Linux,
            user: "deck".into(),
            xdg_data: home.join(".local/share"),
            xdg_config: home.join(".config"),
            win: None,
            home,
        }
    }
    fn windows(&self) -> Host {
        let h = self.home();
        let win = WinDirs {
            app_data: h.join("AppData/Roaming"),
            local_app_data: h.join("AppData/Local"),
            local_app_data_low: h.join("AppData/LocalLow"),
            documents: h.join("OneDrive/Documents"),
            public: h.join("Public"),
            program_data: h.join("ProgramData"),
            windows: h.join("Windows"),
            program_files_x86: h.join("PF86"),
        };
        Host { os: Os::Windows, win: Some(win), ..self.linux() }
    }
    fn run(&self, host: &Host) -> Discovery {
        let m = Manifest::parse(include_str!("fixtures/manifest.yaml")).unwrap();
        discover(host, &m, &self.config)
    }
    fn steam_app(&self, lib: &str, id: u32, dir: &str) {
        self.put(
            &format!("{lib}/steamapps/appmanifest_{id}.acf"),
            format!(
                "\"AppState\" {{ \"appid\" \"{id}\" \"name\" \"N\" \"installdir\" \"{dir}\" }}"
            ),
        );
        fs::create_dir_all(self.home().join(format!("{lib}/steamapps/common/{dir}"))).unwrap();
    }
}

fn json_path(p: &Path) -> String {
    serde_json::to_string(p.to_str().unwrap()).unwrap()
}

fn stored(c: &Candidate) -> Vec<&str> {
    c.scan.as_ref().unwrap().files.iter().map(|f| f.stored.as_str()).collect()
}

fn one(d: &Discovery) -> &Candidate {
    assert_eq!(d.candidates.len(), 1, "{d:#?}");
    &d.candidates[0]
}

const STEAM: &str = ".local/share/Steam";

#[test]
fn steam_proton_in_extra_library() {
    let fx = Fx::new();
    fs::create_dir_all(fx.home().join(STEAM).join("steamapps")).unwrap();
    fx.steam_app("sdcard", 1001, "ProtonQuest");
    fx.put(
        &format!("{STEAM}/steamapps/libraryfolders.vdf"),
        format!(
            "\"libraryfolders\" {{ \"0\" {{ \"path\" {} }} \"1\" {{ \"path\" \"/gone/card\" }} }}",
            json_path(&fx.home().join("sdcard"))
        ),
    );
    let pfx = "sdcard/steamapps/compatdata/1001/pfx/drive_c/users/steamuser";
    fx.put(&format!("{pfx}/AppData/Roaming/pq/saves/a/1.sav"), "x");
    fx.put(&format!("{pfx}/AppData/Roaming/PQ/settings.ini"), "cfg");
    fx.put("sdcard/steamapps/common/ProtonQuest/slots/2.SAV", "y");
    let d = fx.run(&fx.linux());
    let c = one(&d); // native view of the same install is subsumed
    assert_eq!(c.set.launcher, Launcher::SteamProton);
    assert_eq!(c.set.hints.steam_app_id, Some(1001));
    assert!(d.warnings.iter().any(|w| w.contains("offline")), "{:?}", d.warnings);
    // Case-insensitive in a prefix. On-disk spelling is stored.
    if cfg!(target_os = "linux") {
        assert_eq!(stored(c), ["<base>/slots/2.SAV"]); // "PQ" exists exactly, without saves
    }
}

#[test]
fn proton_names_are_case_insensitive() {
    let fx = Fx::new();
    fx.steam_app(STEAM, 1001, "ProtonQuest");
    let user = format!("{STEAM}/steamapps/compatdata/1001/pfx/drive_c/users/steamuser");
    fx.put(&format!("{user}/AppData/Roaming/pq/Saves/a/1.sav"), "x");
    let d = fx.run(&fx.linux());
    let got = stored(one(&d));
    assert_eq!(got[0].to_lowercase(), "<winappdata>/pq/saves/a/1.sav");
}

#[test]
fn steam_native_flags_cloud_and_drops_broad_patterns() {
    let mut fx = Fx::new();
    fx.steam_app(STEAM, 1002, "nn");
    fx.put(".local/share/nn/1.dat", "x");
    fx.put("unrelated.txt", "x");
    let d = fx.run(&fx.linux());
    let c = one(&d);
    assert_eq!(c.set.launcher, Launcher::Steam);
    assert_eq!(c.set.patterns, ["<xdgData>/nn/*.dat"]);
    assert!(c.steam_cloud && c.excluded);
    let include = GameOverride { exclude: Some(false), ..Default::default() };
    fx.config.games.insert("native-nights".into(), include);
    assert!(!one(&fx.run(&fx.linux())).excluded);
}

#[test]
fn installed_game_without_saves_is_a_restore_target() {
    let fx = Fx::new();
    fx.steam_app(STEAM, 1001, "ProtonQuest");
    let user = "steamapps/compatdata/1001/pfx/drive_c/users/steamuser";
    fs::create_dir_all(fx.home().join(STEAM).join(user)).unwrap();
    let d = fx.run(&fx.linux());
    assert_eq!(one(&d).set.launcher, Launcher::SteamProton);
    assert!(!one(&d).present());
}

#[test]
fn steam_flatpak_root() {
    let fx = Fx::new();
    fx.steam_app(".var/app/com.valvesoftware.Steam/.local/share/Steam", 1002, "nn");
    fx.put(".local/share/nn/1.dat", "x");
    assert_eq!(one(&fx.run(&fx.linux())).set.launcher, Launcher::Steam);
}

#[test]
fn steam_non_steam_shortcut() {
    let fx = Fx::new();
    fx.steam_app(STEAM, 9999, "x");
    let mut b = b"\0shortcuts\0\x000\0\x02appid\0".to_vec();
    b.extend(0x9000_0001u32.to_le_bytes());
    b.extend(b"\x01AppName\0Shortcut Game\0\x08\x08\x08");
    fx.put(&format!("{STEAM}/userdata/5/config/shortcuts.vdf"), b);
    let user =
        format!("{STEAM}/steamapps/compatdata/{}/pfx/drive_c/users/steamuser", 0x9000_0001u32);
    fx.put(&format!("{user}/Documents/SC/s"), "x");
    let d = fx.run(&fx.linux());
    assert_eq!(one(&d).set.launcher, Launcher::SteamShortcut);
    assert_eq!(stored(one(&d)), ["<winDocuments>/SC/s"]);
}

#[test]
fn heroic_native_and_flatpak() {
    for (cfg, launcher) in [
        (".config/heroic", Launcher::Heroic),
        (".var/app/com.heroicgameslauncher.hgl/config/heroic", Launcher::HeroicFlatpak),
    ] {
        let fx = Fx::new();
        let prefix = fx.home().join("Prefixes/Saga");
        fx.put(
            &format!("{cfg}/legendaryConfig/legendary/installed.json"),
            r#"{"AppX":{"title":"Epic Saga","install_path":"/nope","platform":"Windows"}}"#,
        );
        fx.put(
            &format!("{cfg}/GamesConfig/AppX.json"),
            format!(r#"{{"AppX":{{"winePrefix":{}}}}}"#, json_path(&prefix)),
        );
        // Proton under Heroic keeps the prefix in `pfx`; Wine user is the login.
        fx.put("Prefixes/Saga/pfx/drive_c/users/deck/AppData/Local/Saga/7656/slot.sav", "x");
        let d = fx.run(&fx.linux());
        let c = one(&d);
        assert_eq!(c.set.launcher, launcher);
        assert!(c.has_registry);
        assert_eq!(stored(c), ["<winLocalAppData>/Saga/<storeUserId>/slot.sav"]);
        assert_eq!(c.scan.as_ref().unwrap().store_user_id.as_deref(), Some("7656"));
        // A second account must not collapse onto the first.
        fx.put("Prefixes/Saga/pfx/drive_c/users/deck/AppData/Local/Saga/8888/slot.sav", "y");
        let d = fx.run(&fx.linux());
        assert_eq!(
            stored(one(&d)),
            ["<winLocalAppData>/Saga/7656/slot.sav", "<winLocalAppData>/Saga/8888/slot.sav"]
        );
    }
}

#[test]
fn heroic_gog_by_id() {
    let fx = Fx::new();
    let prefix = fx.home().join("P");
    fx.put(
        ".config/heroic/gog_store/installed.json",
        r#"{"installed":[{"appName":"2001","install_path":"/x/Other Name","platform":"windows"}]}"#,
    );
    fx.put(
        ".config/heroic/GamesConfig/2001.json",
        format!(r#"{{"2001":{{"winePrefix":{}}}}}"#, json_path(&prefix)),
    );
    fx.put("P/drive_c/users/deck/Documents/Tale/deep/er/a.tale", "x");
    fx.put("P/drive_c/users/deck/Documents/Tale/b.tale", "x");
    fx.put("P/drive_c/users/deck/Documents/Tale/ignore.txt", "x");
    let d = fx.run(&fx.linux());
    assert_eq!(
        stored(one(&d)),
        ["<winDocuments>/Tale/b.tale", "<winDocuments>/Tale/deep/er/a.tale"]
    );
}

#[test]
fn lutris_wine_game() {
    let fx = Fx::new();
    let data = fx.home().join(".local/share/lutris");
    fs::create_dir_all(&data).unwrap();
    let c = rusqlite::Connection::open(data.join("pga.db")).unwrap();
    c.execute_batch(
        "CREATE TABLE games (name TEXT, runner TEXT, directory TEXT, configpath TEXT, installed INT);
         INSERT INTO games VALUES ('Lutris Legend','wine','','ll-1',1);
         INSERT INTO games VALUES ('GOG Tale','wine','','x',0);",
    )
    .unwrap();
    drop(c);
    fx.put(
        ".local/share/lutris/games/ll-1.yml",
        format!("game:\n  prefix: {}\n  exe: /x/y.exe\n", json_path(&fx.home().join("LP"))),
    );
    fx.put("LP/drive_c/users/Public/LL/save.bin", "x");
    let d = fx.run(&fx.linux());
    assert_eq!(one(&d).set.launcher, Launcher::Lutris);
    assert_eq!(stored(one(&d)), ["<winPublic>/LL/save.bin"]);
}

#[test]
fn windows_steam_epic_and_gog() {
    let fx = Fx::new();
    fx.steam_app("PF86/Steam", 1001, "ProtonQuest");
    fx.put("AppData/Roaming/PQ/saves/1", "x");
    fs::create_dir_all(fx.home().join("Games/Saga")).unwrap();
    fx.put(
        "ProgramData/Epic/EpicGamesLauncher/Data/Manifests/1.item",
        format!(
            r#"{{"DisplayName":"Epic Saga","InstallLocation":{}}}"#,
            json_path(&fx.home().join("Games/Saga"))
        ),
    );
    fx.put("AppData/Local/Saga/u1/slot.sav", "x");
    let gal = fx.home().join("ProgramData/GOG.com/Galaxy/storage");
    fs::create_dir_all(&gal).unwrap();
    let dir = fx.home().join("GOG/T");
    fx.put("GOG/T/goggame-2001.info", r#"{"name":"Whatever"}"#);
    let c = rusqlite::Connection::open(gal.join("galaxy-2.0.db")).unwrap();
    c.execute_batch("CREATE TABLE InstalledBaseProducts (productId INT, installationPath TEXT)")
        .unwrap();
    c.execute("INSERT INTO InstalledBaseProducts VALUES (2001, ?1)", [dir.to_str().unwrap()])
        .unwrap();
    drop(c);
    fx.put("OneDrive/Documents/Tale/a.tale", "x"); // redirected Documents
    let d = fx.run(&fx.windows());
    let got: Vec<_> = d.candidates.iter().map(|c| (c.set.launcher, stored(c)[0])).collect();
    assert_eq!(
        got,
        [
            (Launcher::Epic, "<winLocalAppData>/Saga/<storeUserId>/slot.sav"),
            (Launcher::Gog, "<winDocuments>/Tale/a.tale"),
            (Launcher::Steam, "<winAppData>/PQ/saves/1"),
        ]
    );
}

#[test]
fn broken_launcher_files_warn_without_hiding_others() {
    let fx = Fx::new();
    fx.put(".config/heroic/gog_store/installed.json", "{nope");
    fx.put(".local/share/lutris/pga.db", "not a database, not at all");
    fx.put(&format!("{STEAM}/steamapps/appmanifest_5.acf"), "\"AppState\" {");
    fx.steam_app(STEAM, 1002, "nn");
    fx.put(".local/share/nn/1.dat", "x");
    let d = fx.run(&fx.linux());
    one(&d);
    assert_eq!(d.warnings.len(), 3, "{:?}", d.warnings);
}

#[test]
fn overrides_add_replace_exclude_and_persist() {
    let mut fx = Fx::new();
    fx.steam_app(STEAM, 1002, "nn");
    fx.put(".local/share/nn/1.dat", "x");
    fx.put(".local/share/nn/2.dat", "x");
    fx.put("extra/e.bin", "x");
    let file = fx.home().join("config.toml");
    fs::write(&file, "# mine\n[backend]\nkind = \"s3\" # keep\n").unwrap();
    let host = fx.linux();
    let mut over = GameOverride {
        paths: vec![host.native_env().to_pattern("~/extra").unwrap()],
        exclude_paths: vec!["<xdgData>/nn/2.dat".into()],
        ..Default::default()
    };
    fx.config.save_game(&file, &Fsx::default(), "native-nights", Some(over.clone())).unwrap();
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains("# mine") && text.contains("# keep"), "{text}");
    fx.config = Config::load(&file).unwrap();
    assert_eq!(fx.config.game("native-nights"), over);
    let d = fx.run(&host);
    let mut got = stored(one(&d));
    got.sort();
    assert_eq!(got, ["<home>/extra/e.bin", "<xdgData>/nn/1.dat"]);

    over.replace = true;
    fx.config.save_game(&file, &Fsx::default(), "native-nights", Some(over)).unwrap();
    let d = fx.run(&host);
    assert_eq!(stored(one(&d)), ["<home>/extra/e.bin"]);

    fx.config.save_game(&file, &Fsx::default(), "native-nights", None).unwrap();
    assert!(Config::load(&file).unwrap().games.is_empty());
    assert!(fx.config.save_game(&file, &Fsx::default(), "../x", None).is_err());
    fs::write(&file, "games = 3").unwrap();
    assert!(matches!(Config::load(&file), Err(Error::Parse { .. })));
}

#[test]
fn custom_game_with_globs() {
    let mut fx = Fx::new();
    fx.put("mygame/a.sav", "x");
    fx.put("mygame/a.txt", "x");
    let host = fx.linux();
    let over = GameOverride {
        name: Some("My Game".into()),
        paths: vec![host.native_env().to_pattern("~/mygame/*.sav").unwrap()],
        ..Default::default()
    };
    let id = new_custom_id();
    fx.config.games.insert(id.clone(), over);
    let d = fx.run(&host);
    assert_eq!(one(&d).set.game_id, id);
    assert_eq!(one(&d).set.title, "My Game");
    assert_eq!(stored(one(&d)), ["<home>/mygame/a.sav"]);
}

#[cfg(unix)]
#[test]
fn r12_missing_card_is_offline_not_empty() {
    let mut fx = Fx::new();
    let gone = fx.home().join("card/game/*.sav");
    // Outside every placeholder, so it becomes an <abs> pattern.
    let host = Host { home: "/nonexistent-home".into(), ..fx.linux() };
    let p = format!("<abs>{}", gone.to_str().unwrap());
    let over = GameOverride { name: Some("C".into()), paths: vec![p], ..Default::default() };
    fx.config.games.insert("custom-c".into(), over);
    let d = fx.run(&host);
    assert!(matches!(one(&d).scan, Err(Error::Offline(_))));
}

#[cfg(unix)]
#[test]
fn symlinks_are_reported_never_followed() {
    let mut fx = Fx::new();
    let outside = fx.put("outside/secret", "x");
    fx.put("g/real", "x");
    std::os::unix::fs::symlink(&outside, fx.home().join("g/link")).unwrap();
    std::os::unix::fs::symlink(outside.parent().unwrap(), fx.home().join("g/dir")).unwrap();
    fx.put("g/.saveharbour-staging-1/x", "engine leftovers are not saves");
    let over = GameOverride {
        name: Some("G".into()),
        paths: vec!["<home>/g".into()],
        ..Default::default()
    };
    fx.config.games.insert("custom-g".into(), over);
    let d = fx.run(&fx.linux());
    assert_eq!(stored(one(&d)), ["<home>/g/real"]);
    assert_eq!(one(&d).scan.as_ref().unwrap().skipped.len(), 2);
}

#[test]
fn covers_matches_globs_and_directories() {
    let fx = Fx::new();
    let env = fx.linux().native_env();
    let h = fx.home();
    let c = |p: &str, f: &str| resolve::covers(&env, p, &h.join(f));
    assert!(c("<home>/a", "a/b/c"));
    assert!(c("<home>/a/**/x.sav", "a/x.sav"));
    assert!(c("<home>/a/**/x.sav", "a/b/c/x.sav"));
    assert!(c("<home>/a/s[0-9].sav", "a/s1.sav"));
    assert!(c("<home>/a/s[0].sav", "a/s[0].sav")); // literal brackets
    assert!(!c("<home>/a/*.sav", "a/b/x.sav.d"));
    assert!(!c("<home>/a", "ab"));
    assert!(!c("<nope>/a", "a"));
}
