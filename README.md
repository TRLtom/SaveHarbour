# SaveHarbour engine

Save-file discovery, snapshots and crash-safe restore for PC and handheld
gaming. This repository is the open (MIT) engine plus a thin CLI.

- `crates/saveharbour-core`: all logic
- `crates/saveharbour-cli`: the `saveharbour` binary
- `desktop`: window and tray for Windows and Linux (Tauri 2)

## Build and test

```sh
cargo build --release
cargo test
cargo fmt --check && cargo clippy --all-targets -- -D warnings
```

Tests never use the network. There is no telemetry. Network requests are the
Ludusavi manifest download by `scan` (skip it with `scan --offline`) and, once you
have set up a remote backend, `sync`, `devices`, `doctor` and `backend test`.

The desktop app is not built by default. On Linux it needs
`libwebkit2gtk-4.1-dev` and `libayatana-appindicator3-dev`:

```sh
cargo build --profile release-desktop -p saveharbour-desktop
cargo test --all
node --test desktop/test/*.mjs
```

## Install a release

Tagged releases carry prebuilt files: Linux x86-64 (static, so it runs on any
SteamOS), Linux aarch64 (experimental — no device has run it), Windows x86-64,
and the Decky plugin zip. The installers read the release's `SHA256SUMS` and
check the download before installing it; nothing is piped into a shell.

```sh
bash scripts/install.sh            # Linux, engine to ~/.local/bin
bash scripts/install.sh --decky    # Steam Deck, plugin to ~/homebrew/plugins
```

On Windows, `scripts/install.ps1` does the same for the command line. How a
release is cut, and what it contains, is in [docs/releasing.md](docs/releasing.md).

## Use

```sh
saveharbour scan
saveharbour watch                    # back up games when they exit
saveharbour snapshot hades-ii
saveharbour list hades-ii
saveharbour restore hades-ii <snapshot> --dry-run
saveharbour restore hades-ii <snapshot>
saveharbour verify
saveharbour gc --dry-run
saveharbour backend set s3 …          # sync between devices: docs/sync.md
saveharbour sync
saveharbour doctor                   # what is wrong?
saveharbour override new --name "My Game" "~/games/my game/saves"
```

`watch` needs no configuration. It keeps one automatic snapshot per game; stop it
with Ctrl-C or SIGTERM. While it runs it holds the engine lock, so stop it before
`snapshot`, `restore` or `list`. Run `scan` once first to fetch the game list.

Running games are recognised from their processes and never touched. For games
without an install the engine knows of (custom games) it cannot tell, and
`--assume-not-running` is your confirmation that the game is closed. Every command
takes `--json`; `watch` then prints [events](docs/events.md).

Exit codes: 0 ok, 1 other, 2 usage/not found, 10 game running or unknown,
20 backend unreachable, 21 credentials missing or rejected, 30 integrity, 40 disk
or backend full, 130 interrupted. A pending conflict is not an error.

## Reading order for review

1. `fsx.rs`: the only code that mutates the filesystem
2. `store/`: blobs, snapshots, GC
3. `restore/`: `mod.rs` (sequence), `apply.rs`, `live.rs`, `recover.rs`
4. `engine.rs`: lock, recovery first, public API
5. `watch/`: daemon; `platform/detect.rs`: is a game running?
6. `resolve/`, `discovery/`, `manifest/`: read-only

## Safety invariants and their tests

`core` = `crates/saveharbour-core/tests`, `cli` = `crates/saveharbour-cli/tests/e2e.rs`.

| Invariant | Tests |
|---|---|
| S1 atomic writes | `fsx.rs` unit test; core `s5_*`, `random_crashes_never_mix_states` |
| S2 hands off running games | core `s2_*` (four tests), `process.rs`, `never_while_running_*`; cli `exit_codes`, `running_game_is_detected_*` |
| S3 reversible | core `s3_*`, `round_trip_is_identity`; cli `read_only_store_aborts_restore` |
| S4 no unrecorded deletion | core `s4_*`, `s5_crash_at_every_step_*` |
| S5 crash recovery | core `s5_*` (crash at every step, and again during recovery), `transient_failure_*`, `persistent_failures_*`; cli `killed_restore_recovers_on_next_start` |
| S7 backup is read-only | core `s7_capture_does_not_touch_saves` |
| S8 immutability (local part) | core `s8_*`, `recapture_heals_*`, `gc_respects_lease_*` |
| S9 verified before staged | core `s9_*` |
| S11 retention floor | core `s11_gc_never_violates_the_floor` |
| S12 ownership, no root | core `s12_*`; cli `s12_binary_refuses_root` |
| S13 disk floor | core `s13_*` |
| S10 local first | core `sync.rs`: `offline_queues_and_catches_up`, `full_backend_still_downloads` |
| S14 no silent overwrite | core `sync.rs`: `conflict_matrix`, `crash_anywhere_*`, `converges_and_loses_nothing` |
| S6 | not in this milestone (launch wrapper) |

Limits of these tests: crashes are simulated as process death (in-process, and a
real `abort()` in the CLI tests), not power loss. Disk-full and permission errors
are mostly injected at the write seam. S2 is checked against fake and
real Linux processes and the engine's own write log, not fanotify/ETW. The Windows
process listing is tested with a real process on Windows only. Two S12 tests do their real work
only when the suite runs as root.

Judgement calls are in [DEVIATIONS.md](DEVIATIONS.md).

## Support development

The engine and the Decky plugin are free, MIT-licensed, and complete without
anything else. Sponsorship pays for the time that keeps the free part working —
testing on real Decks, and the small costs of keeping it downloadable. It does
not unlock paid features: the paid version is a one-off purchase when it ships.
See [docs/support.md](docs/support.md).
