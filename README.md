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

Tests never use the network. There is no telemetry. The only network request is
the Ludusavi manifest download by `scan` (skip it with `scan --offline`).

The desktop app is not built by default. On Linux it needs
`libwebkit2gtk-4.1-dev` and `libayatana-appindicator3-dev`:

```sh
cargo build --profile release-desktop -p saveharbour-desktop
cargo test --all
node --test desktop/test/*.mjs
```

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
30 integrity, 40 disk space.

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
