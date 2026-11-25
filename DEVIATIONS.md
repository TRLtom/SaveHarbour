# Deviations and judgement calls

`SCOPE.md` is the source of truth; the D1–D8 brief overrides it where they
differ. Each line: the call, then why.

## Brief vs scope

- **Two crates, not nine.** The brief asks for `saveharbour-core` + `saveharbour-cli`; §15's crates are modules of core. Boundaries are enforced by `tests/architecture.rs` (text search) and module privacy instead of crate visibility.
- **Manifest pinned to a commit, refreshed at most weekly.** The brief says pin, §8 says latest. `DEFAULT_REV` is a commit, `[manifest] rev` changes it, the ETag / ≥95% / full-parse rules of §8 apply. Consequence: new games need a new pin.
- **Only `scan` uses the network** (`--offline` disables it). Every other command uses the cache. Since 2026-11-25 the sync commands also use it, if a remote backend is set up.
- **CLI names follow the brief** (`snapshot`, `list`, `override`), not §13 (`backup`, `history`, `games`).
- **"S6 never touch a running game" in the brief is S2 in §11.** Implemented and tested as S2. S6 (the `run` launch wrapper) is D9 in §16, but the D9 brief does not ask for it: still not built.
- **"Refcounted blobs" are counted from the snapshot files on every GC run**, never stored. Stored counters can drift; §7 asks for mark-and-sweep.
- **No `cargo-deny`.** §16 lists it under D1, the brief's D1 list does not. Not set up.

## Safety

- **Unknown process state refuses snapshots as well as restores.** S2 only covers writes, but a snapshot of a half-written save is a bad backup. A game whose hints cannot prove anything (custom games) still needs `--assume-not-running`; a known running game beats the flag.
- **Interrupted restores are rolled back, not forward**, until the `committed` journal phase. One direction is easier to audit, and the old state is proven to be in the store. From `committed` on they are completed.
- **If the game starts in the middle of the rename loop, we stop and leave the journal.** Rolling back would write under a running game (S2). Until recovery, that game's saves can be a mix of old and new files (each file intact) and snapshot/restore of it are refused.
- **Content the game wrote onto such a mix is snapshotted before rollback**, reported, and restorable. Files the restore had not reached are left as the game wrote them.
- **R3 vs S2:** when a game starts during staging, the staging directory is still deleted (R3 says "staging cleaned"), although it lies under a save root. Crash recovery, by contrast, waits for the game to stop.
- **Head is updated before the journal is cleared** (§11 lists the reverse), so a crash between the two can still complete it.
- **Removed files are moved into staging first**, so "was this step applied?" can always be read from disk.
- **Snapshots record their `patterns`** (extra field in the §7 schema, optional on read). Restoring an old snapshot never deletes files in locations added to the game later. This narrows FR-9.
- **Restore refuses** paths outside the game's current patterns, symlinks below a save root, files it did not scan, and files owned by another user (S12: ownership could not be kept).
- **Modes:** a replaced file keeps its live mode and group; a new file gets the recorded mode, else the default. mtime comes from the snapshot.
- **Symlinks below a save root are skipped and reported**, never followed. Literal pattern components may be symlinks (relocated folders). A symlinked save *file* is therefore not backed up.
- **An empty save is not snapshotted** (except as pre-restore). Zero files usually means an unmounted disk.
- **A snapshot is all-or-nothing**: unreadable, non-Unicode or constantly changing files fail it.
- **A corrupt blob hit by dedupe is renamed aside** and rewritten. S8 forbids overwriting; keeping a bad blob would poison new snapshots.
- **Dedupe touches the blob's mtime**, restarting GC's grace period. Metadata only.
- **48 h GC grace and the lease also apply to local stores**, because the folder may be a NAS share. GC stops if any snapshot, head or journal is unreadable.
- **Free policy vs S11:** recent pre-restore snapshots (<30 days) stay even if there are several. S11 wins.
- **`gc` prunes nothing unless `--retention free`.** The tiered paid policy belongs to the closed `sync` crate (D18).
- **`STORE.json` is never created in a non-empty folder.**
- **A damaged `device.json` is an error**, not a new identity.
- **S13 for restore:** 2× the snapshot size is required on every save root's disk, and 500 MB in the store for the safety snapshot.
- **Elevated Windows processes are allowed**; S12 speaks of root, and ACLs are unaffected.

## Process watching and `watch` (D9)

- **Automatic snapshot on exit is free** (product decision 2026-11-23; §3 is updated, FR-6 and §13 still say paid).
- **An automatic snapshot replaces only this device's previous automatic one.** Manual snapshots are never removed by the daemon, so a game can have one of each. Strictly "one per game" would mean silently deleting a backup the user made on purpose.
- **S11 wins here too:** an automatic snapshot that was restored (the head's base), or is pinned, is kept until it is superseded as base.
- **Nothing is replaced when saves are unchanged (FR-6) or missing.** With one snapshot, replacing it for nothing only adds risk.
- **The new snapshot's blobs are read back before it is committed** and the old one is removed, under the GC lease. Blobs are swept at most daily by the daemon (KeepAll policy).
- **Unknown never makes a snapshot due and never begins a session.** Otherwise one failed process listing would replace every game's only snapshot.
- **The game is checked again after reading, before committing.** A game that starts during a snapshot aborts it.
- **`watch` holds `store.lock` for its lifetime**, as the brief says. So manual `snapshot`/`restore`/`list` need the daemon to be stopped (docs/events.md).
- **SIGTERM cuts the settle delay short**: a game that has exited is snapshotted at once, since the device is probably being switched off.
- **`watch` uses no network** ("only `scan` uses the network" stands). Without a cached manifest it finds nothing and says so.
- **A failed snapshot is retried on the game's next exit**, not sooner (brief).
- **Several installs of one game with saves** are refused: they would replace each other's only snapshot.
- **Discovery runs in a child process** (hidden `discover` command): parsing the manifest needs some 400 MB for a second; FR-20 allows the daemon 60 MB. It runs at start, at exits, and every 10 minutes while nothing is running.
- **A missing store (unmounted disk) is an error, never recreated** by the daemon.
- **Polling is 5 s idle, 2 s active on both systems** (§12 says 3 s on Linux). Sessions shorter than 5 s can be missed.
- **Linux: processes that cannot be inspected** (non-dumpable, e.g. gamescope) count as unknown only if their command line is empty or a relative path; otherwise every game on a Deck would be unknown forever. Other users' processes are judged by command line only.
- **Linux: a process listing inside a Flatpak sandbox is refused**, because the host's games are invisible there.
- **Anything left behind with the game's app id or Wine prefix** (crash handlers, `wineserver`) counts as the game still running. Games that share one prefix are seen as running together.
- **Windows: no command lines or environments** are read; games need a known install directory. Processes that cannot be opened count as unknown if their name is that of an `.exe` in the install directory (listing cached for an hour).
- **`RunningAppID` only adds "running"**, and only while Steam itself runs: the value survives a crash.
- **The store lock is held per operation, not for the daemon's life.** A separate `watch.lock` makes the daemon a single instance, and the engine is reopened for each snapshot, so `snapshot`, `restore`, `list` and `verify` work while `watch` is running — which is what the Decky plugin needs. Cost: reopening re-runs journal recovery per exit (a directory scan), and a second CLI command that lands inside the same few milliseconds gets `locked` instead of waiting.
- **A store that has gone away is detected by its `STORE.json`, not by being absent.** Because the engine is reopened per operation, an unmounted card would otherwise be initialised afresh at the same path; the taker remembers the root it first opened and reports `offline` instead.
- **Steam Cloud games are included by default** (they used to be excluded). A save the user expects to be backed up matters more than a duplicate, and excluding them made the free tier a no-op on a library where most games sync to the cloud. `steam-cloud` is still flagged in `scan`, and `override exclude` opts a game out.
- **The Deck build is static (`x86_64-unknown-linux-musl`).** The glibc build needed 2.39, which is newer than some SteamOS releases; a static-pie binary has no floor at all. CI builds and checks it (`scripts/build-deck.sh`). Cost: the binary is ~10 MB and cannot use the system's nss/dlopen-based lookups, which nothing here needs.

## Remote storage and credentials (D14–D15, 2026-11-25)

- **§15 puts remote backends in the closed `sync` crate; they are modules of the MIT core here** (brief). Gate and policy stay outside. (The CLI calls them since D18.)
- **The local `Store` is unchanged and not behind `StorageBackend`.** The trait is for copies of the store; `LocalBackend` is its reference implementation, on the same layout.
- **`keyring` 3, not 4:** it reaches Secret Service without an async runtime and with libdbus compiled in, which the static Deck build needs. `Cargo.lock` lists its zbus/openssl alternatives, but they are not compiled.
- **A keyring in which the entry is missing also falls through to `credentials.toml`**, not just an unusable one. If the keyring is out of reach when credentials are replaced, its older entry wins again once it is back.
- **`credentials.toml` that others can read is refused** (Unix). On Windows it has the ACL of its folder.
- **`[backend]` is validated when used, not on load**: a bad one must not stop local backups. Unknown keys in it are refused then, so a secret there is noticed; its value is never kept. toml's error snippets are no longer shown, as they quote the file.
- **`rcd` also gets `--rc-serve` and `--config=`**: downloads go through our own process (S9, and only `fsx` writes files), and the user's `rclone.conf` is not read. The rc user and password are in the environment, not on the command line.
- **The child's environment is an allowlist** (temp folder, `SYSTEMROOT`). Proxies and custom CA variables are therefore not honoured.
- **The WebDAV password is obscured by `rclone obscure -`** (stdin), because rclone expects that form in its environment.
- **`RCLONE_IGNORE_TIMES`:** without it rclone skips a move onto a file of equal size on servers that cannot set times, and heads all have one size.
- **WebDAV cannot replace atomically through rclone**: it deletes the old object, then moves. Only a device's own head is ever replaced. See `RcloneBackend`.
- **S3 bodies given as bytes are one PUT up to 16 MiB**, above that one multipart upload (atomic as well). Files are one PUT up to 5 GiB.
- **`probe` asks Nextcloud as plain WebDAV (`vendor=other`)** and S3 for server time; otherwise both return the client's own time and hide skew.
- **Backend status codes are read from rclone's messages**, the only place they are. Quota wins over 403. Anything not recognised is retried, at most hourly.
- **Missing credentials stop like rejected ones; a missing rclone is retried.** After a full backend, downloads go on.
- **Three restarts are counted without an answer in between**, so a daemon survives rare crashes over months. After that the backend object stays unavailable.
- **If the engine itself is killed with SIGKILL, rclone is left running.** It is stopped in every other case; `PR_SET_PDEATHSIG` needs `unsafe`, which is forbidden.
- **A password is not wiped from memory after use.**
- **Not verified against a real rclone in this job** (none here, and the brief forbids downloading it). The rc API is tested against a stand-in; `real_rclone_conforms` in `tests/rclone.rs` is there to be run by hand.

## Sync engine (D16–D17, 2026-11-25)

- **The brief says push when "R descends from L"; §10 says when R is an *ancestor* of L.** §10 is implemented. The brief's wording would push an old version over a newer one.
- **Pull also when R simply descends from L.** §10 step 3 asks for L == B, but B only changes on a restore or pull, so a device that only ever pushed would see every reply as a conflict. R contains L, so nothing is lost.
- **Heads are at `devices/<id>/games/<game>/head.json` on the backend** (brief), not `heads/<game>/<id>.json` (§7). The local store keeps §7's layout.
- **R is the newest of the heads that neither L nor another head already includes.** Taking simply the newest lets a wrong clock hide a successor forever.
- **Merges are tags.** When L wins, a successor of L tagged `merged:<R>` is made, so others follow instead of finding the same conflict again. The schema has one `parent`; tags are free text, so the snapshot format is unchanged. It keeps the time and device of L.
- **"Retagged" is a copy.** Snapshots are immutable (S8), so the loser gets a child with trigger and tag `conflict-loser`. Its 90 days count from the resolution. It is uploaded with the next push.
- **Equal file sets without common history are not a conflict**: one device (smaller snapshot id) merges, the other pulls.
- **An older snapshot the user restored becomes a new version** before syncing (same for a history with pruned snapshots). Otherwise the next pull would undo the restore.
- **Skew comes from `probe()`**, right after writing the device file, not from that file's `Last-Modified`: on Nextcloud that is the client's own time, and skew would look like a trusted 0. A probe that took over 60 s, or during which the clock went back, is dropped.
- **Trust needs two samples.** One agrees with nothing. Consequence: conflicts on a device's first sync always ask.
- **An outlier is left out of the smoothed value but ends trust** until it has aged out ("trusted only if the samples agree").
- **A snapshot's time is trusted only if its recorded skew is within 60 s of its device's smoothed skew.** Snapshots from before the first measurement record 0.
- **`devices/<id>.json` has a new field, `skew_samples_ms`**, so that other devices can judge trust. It is written twice per sync (before and after measuring).
- **Pending conflicts are never resolved by time later**, but end by themselves when another device's choice includes ours. Nothing of a pending game is uploaded.
- **If saves change between snapshot and restore, the pull is aborted** (`changed`), also when no game was seen running.
- **No saves on disk, but a head: left alone** (`no-saves`), neither pulled nor pushed as a deletion.
- **A game with files excluded here that other devices sync is refused** (`invalid`): its snapshots would delete those files elsewhere.
- **The own head on the backend counts as another device's if it is not the one last written**, e.g. after adopting an id or losing `sync.json`. Adopting an id that is still in use elsewhere cannot be detected.
- **Unreadable heads of other devices are skipped**; a gap in the history counts as "does not descend". At worst that asks.
- **History is walked to its root through manifests**, remembered in memory. Remote retention (D18) must keep ancestors or accept conflicts; the remote is never pruned in this job.
- **The sync module is in the MIT core**, like the backends (§15: closed). No daemon trigger calls it yet (FR-15); the CLI does since D18.
- **The engine lock is held during transfers**, so a slow download delays other commands.
- **The device id stays a v4 UUID** (122 random bits). A name in `device.json` wins over `config.toml`.
- **Windows was type-checked and linted only** (no Windows linker here); CI runs the tests there.

## Desktop app (D19–D20, 2026-11-25)

- **In this MIT workspace** (brief); §15 has it in the closed part. Plain HTML and JS instead of §12's shared React: no bundler, and nothing to keep in step with Decky's UI kit.
- **The app runs the engine in its own process**, not through a daemon with RPC (§5's drawing): there is no RPC, and the brief asks for the library API.
- **Wiring both front ends need moved from the CLI to `core::setup`**, and finding games in a child process to `core::watch`. New in core: `Interruptible`, `Unreachable`, `sync::review`, `[desktop]` settings, `store_in_keyring`, `Syncer::is_ready`. Snapshot format and sync algorithm are unchanged.
- **First caller of sync** (FR-15): at start, after snapshots, every 15 minutes, and on request.
- **Sync never blocks a restore:** the backend is asked before the engine is opened; during a transfer, whoever needs the engine interrupts sync, which starts over later. An operation left behind may still complete on the backend; no other sync starts until it has ended.
- **`watch.lock` decides who works in the background.** If the CLI or another session has it, the app neither watches nor syncs, not even on request, and says so; snapshot, restore and conflict choices still work. If the app has it, `saveharbour watch` is refused. It is held for sync alone too, and free when both are off or paused.
- **The CLI and the Decky plugin get `locked` while the app is transferring.**
- **"Pause sync" leaves automatic snapshots on.** While paused, pending counts and conflicts are those last seen, so after a start in paused state none are shown.
- **Credentials go to the keyring or are not saved.** The core's `credentials.toml` fallback is read but never written here (brief: keyring only), so a Linux desktop without Secret Service cannot set up a remote in the app.
- **Another endpoint or kind needs new credentials**: a stored password is not sent to a server it was not entered for.
- **`game_running` can be overruled by a checkbox, per operation**, like `--assume-not-running`: never for a game that is seen running.
- **Automatic snapshots are on by default**, as with `watch`. Retention `free` is opt-in, confirmed, and runs daily.
- **The app updates the game list at start** (at most weekly), like `scan`: there is no terminal to run it from.
- **Amber is for what passes by itself or waits for a choice** (pending, unreachable, conflict, skew); red for what does not (credentials, quota, no rclone, damaged or failed snapshots). The shape differs as well as the colour.
- **Closing hides the window even if no tray icon is visible** (GNOME without an extension). A second launch brings it back.
- **The other device's name is not shown in conflicts**, only its id: names are on the backend and not kept locally.
- **Not a default workspace member**, so the CLI and the static Deck build do not need WebKitGTK. `cargo test --all` does.
- **`release-desktop` profile:** 11.6 MB on Linux, against 25.6 MB with `release`.
- **Windows was type-checked and linted with a stand-in C toolchain**, never linked or run. CI compiles the tests there but does not run them: test binaries lack the manifest the GUI libraries need. Logout on Windows is not an orderly quit, so a pending exit snapshot can be missed.
- **No notifications, installer or signing** (§14): not in the brief.
- **Not verified:** the tray icon on a real desktop, a real rclone, a real keyring, the conflict screen with a live conflict.

## Sync in the CLI (D18, 2026-11-25)

- **No licence gate and no retention tiers.** D18 in §16 has both; the brief asks for the wiring only.
- **Exit code 11 (§13, conflict pending) is not used**: the brief says conflicts are not errors. 20, 21 and 40 (also for a full backend) are, and 130 after a signal. `doctor` is 0 or 1.
- **A game that fails makes `sync` fail, with 1, 30 or 40.** Running games, saves that changed meanwhile and vanished saves are skips, so 0.
- **An unreachable backend does not end `sync` early**: the local snapshots are taken first (S10), then it exits with 20 or 21.
- **The backend is asked before the engine is opened**, as in the desktop app, so a dead server does not block other commands. It is probed twice per sync therefore.
- **`sync` does not ask for `watch.lock`**, unlike the desktop app: it is a foreground command, and on a Deck `watch` always runs. Cost: an exit snapshot during a long transfer can be missed. It prints a note, and the next sync takes it.
- **Default `credential_ref` is `saveharbour/<kind>/<hash of the endpoint>`**, not §9's `…/default`: credentials then never follow the configuration to another server.
- **The secret is read from a prompt or stdin, never from an argument or the environment.** `rpassword` is the one new dependency: hidden input on both systems without `unsafe`.
- **The CLI writes the `credentials.toml` fallback** (brief), with a warning; the desktop app still does not.
- **`backend show` hides all but kind and endpoint while the section is invalid**: what is wrong there may be a secret in the wrong place. A secret given as a valid-looking `credential_ref` or bucket cannot be told apart.
- **`conflict defer` changes nothing**: pending is the state of a conflict until somebody chooses, and the on-disk format is fixed. It checks that there is one.
- **`conflict use --device`** takes the two devices of the pending conflict only. A third device's version is compared at the next sync.
- **The other device's name is shown in conflicts only if the store is shared**; otherwise its id (see D19).
- **`devices adopt` refuses ids that neither store nor backend know**: a typing error would become a new identity.
- **`doctor` does not open the engine**, so it works while the lock is held, and changes nothing but probe files that it removes. **Who holds a lock** is known on Linux only (`/proc/locks`); elsewhere, and where the file system hides it, it says "another process". An unheld lock is taken for an instant to find out.
- **`doctor`'s last error class is that of the last CLI sync**, from the new `last-sync.json` in the state folder (time and error kinds only). The syncer's own state is in memory, and the desktop app does not write the file. Store, backend and `sync.json` formats are unchanged.
- **There are no log files.** `--verbose` goes to stderr: object names, times, and error texts already cleared by the backend.
- **After a signal rclone is stopped, then the command exits with 130.** A second signal exits at once and, like SIGKILL, can leave rclone running (Ctrl-C in a terminal reaches rclone as well).
- **The tests' fake backend, keyring, rclone and home are debug-only flags**, like `--fake-running`. The real rclone path is covered by a script that prints its environment and fails.
- **New in core:** `sync::conflicts`, `Listing::to_sync` and `Setup::credentials` (moved from the desktop app), `Setup::lenient`, `lock_states`, `rclone::version`, `RcloneBackend::stop`, `Store::devices`. The sync algorithm is unchanged.
- **Not verified:** MinIO, a real rclone, a real keyring. Windows was type-checked and linted with a stand-in C toolchain; CI runs the tests there.
- **The Decky plugin still says that sync is unsupported**; wiring it up is not in the brief.

## Data and discovery

- **No `index.sqlite` / `reindex` yet.** §6 calls it a disposable cache. `rusqlite` is used to read Lutris and GOG databases.
- **`game_id`:** titles whose slug is lossy, reserved or shared get a hash suffix.
- **`<storeUserId>`** stays a placeholder only if exactly one id is found; with several accounts the literal id is stored so they cannot collide. Restoring a placeholder on a device with no such folder fails with "run the game once".
- **Custom paths outside known folders** use `<abs>` (Linux) and `<driveX>` (Windows). These extend Ludusavi's set.
- **Over-broad patterns** (`<home>`, `<winDocuments>/My Games`, `<base>/*` …) are ignored in the manifest and refused in overrides.
- **Proton games are case-insensitive**; the on-disk spelling is reused unless the snapshot itself has names differing only by case.
- **A Steam install seen as native and Proton** is listed once if one view contains the other. Distinct installs need `--source`.
- **GOG on Windows** is read from Galaxy's database, not the registry, so offline-installer games are missed.
- **Heroic games without a `GamesConfig` prefix** are skipped (the default prefix is not guessed).
- **LocalLow and Saved Games** are derived from the home folder: the `dirs` crate does not expose them.
- **Not in this job:** emulator profiles (FR-3), seed list (§8 first run offline), unknown-game heuristics, OneDrive placeholder detection, `\\?\` long paths.

## CLI

- **`--state-dir` and `--store` exist in release builds** (§13: debug only): the store folder is user-chosen. `--fault`, `--fake-running` and `--manifest-file` are debug-only. `--clock-offset` is not implemented.
- **Exit code 1** covers everything without a §13 code; unknown games and snapshots are 2.
