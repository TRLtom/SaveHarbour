# SaveSync engine

Save-file discovery, snapshots and crash-safe restore for PC and handheld
gaming. This repository is the open (MIT) engine plus a thin CLI.

- `crates/savesync-core`: all logic
- `crates/savesync-cli`: the `savesync` binary

## Build and test

```sh
cargo build --release
cargo test
cargo fmt --check && cargo clippy --all-targets -- -D warnings
```

Tests never use the network. There is no telemetry.
