# SaveHarbour Decky plugin

The Steam Deck front end for SaveHarbour: a QAM panel that shows your games,
backs a save up on demand, restores it, and starts or stops the daemon that
backs games up automatically when they close.

It speaks to the engine over the only contract the engine offers: `--json`
output and a line-delimited event stream on stdout. Nothing else is shared.

## Layout

```
plugin.json      Decky metadata (no `root` flag: the plugin runs as `deck`)
main.py          backend; spawns bin/saveharbour, keeps a ring of events
src/copy.ts      every word the panel shows; edit copy here
src/wire.ts      reads what the backend sends, whatever it sends
src/state.ts     state machine (pure)
src/view.ts      what to show for a state (pure)
src/store.ts     calls the backend, polls, holds the state
src/index.tsx    QAM panel (React, @decky/ui): layout only
test/            unit tests, backend tests, render test of the bundle
bin/saveharbour  the static engine, copied in when packaging
dist/index.js    built by `npm run build`
```

## Build

```bash
npm install
npm run build           # dist/index.js
npm run typecheck
npm test                # builds first; needs node 22 and python3
../scripts/build-deck.sh  # the static engine, if you need a fresh one
```

Then assemble what the store expects:

```bash
../scripts/package-plugin.sh  # writes saveharbour-decky-v<version>.zip
```

## Install by hand

On a Deck, `~/homebrew/plugins` belongs to you, so no root is needed:

```bash
mkdir -p ~/homebrew/plugins
unzip -q saveharbour-decky-v<version>.zip -d ~/homebrew/plugins
```

Then restart the loader from Decky's settings, or over SSH:

```bash
sudo systemctl restart plugin_loader
```

The repository's `scripts/install.sh --decky` does the same thing and checks the
release checksum first.

## Notes for the next person

- The backend owns the daemon: starting the plugin does **not** start `watch`
  automatically, because a plugin that silently writes to disk the moment it is
  installed is a bad first impression. The panel has an explicit toggle.
- Restore always goes through the engine, which takes a safety snapshot first.
  The panel never writes to a save file itself.
- `poll_events` returns the engine's events and clears them; the panel turns
  `snapshot_taken` and `error` into toasts and ignores the rest.
- Decky may call backend methods on the class rather than an instance, so all
  state here is module level. Do not add `__init__` state.
- Engine commands run one at a time, in a thread. They work while `watch` runs,
  which only holds `watch.lock`.
- The panel logs nothing. Messages are redacted in `main.py` and again in
  `src/redact.ts`. Keep both lists the same.
- The panel has one "Support development" link, at the bottom under About. It
  does not block, delay or nag anything, and it is not part of the install path.
- S6: nothing here hooks into launching a game. A pending conflict is a dot on
  the icon, a label on the game and one toast; the review opens only on request.

## Sync

The engine's sync (`SyncStatus`) has no CLI command yet, so `sync_status` answers
`{"supported": false}` and the panel shows no sync section. To connect it:

- `sync_status` returns `{"ok": true, "data": {"supported": true, "status": <SyncStatus>}}`.
- `resolve_conflict(game, choice)` takes `local` or `remote`.
- `SyncStatus` names the two snapshots of a conflict and nothing else. File count,
  size and time come from `list` then. The time is the device's own and labelled
  so, and no side is called newer. For full cards add to each conflict, all
  optional: `"sides": {"local": S, "remote": S}` with `S` =
  `{"device_name", "last_played", "files", "bytes", "changed_files"}`.
  `last_played` is `created_at - skew_ms`; `changed_files` is relative to the base.
