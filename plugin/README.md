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
src/index.tsx    QAM panel (React, @decky/ui)
bin/saveharbour  the static engine, copied in when packaging
dist/index.js    built by `npm run build`
```

## Build

```bash
npm install
npm run build           # dist/index.js
../scripts/build-deck.sh  # the static engine, if you need a fresh one
```

Then assemble what the store expects:

```bash
./scripts/package.sh    # writes saveharbour-decky-v<version>.zip
```

## Install by hand

```bash
sudo cp -r SaveHarbour /home/deck/homebrew/plugins/
sudo systemctl restart plugin_loader
```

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
