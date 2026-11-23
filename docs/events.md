# `saveharbour watch` events

This is the integration point for the Decky plugin and other front ends.

```sh
saveharbour --json watch
```

Nothing else is needed: no configuration, no other flags. One JSON object per
line on stdout, UTF-8, flushed after each line. stderr is free text for logs.

## Rules for consumers

- Every line has `v` (schema version, 1), `time` (RFC 3339, UTC) and `event`.
- Ignore unknown events, unknown fields and unknown values of `kind`. New ones
  may be added without changing `v`; removing or changing one changes `v`.
- `game` is the id used by every other command; `title` is for display.
- Keep reading stdout. When it is closed, the daemon notices at its next event
  (at most about a minute), finishes games that have already exited, and ends.

## Life cycle

- **Start:** run `saveharbour --json scan` first, at least once. It is the only
  command that uses the network, and without its game database `watch` finds
  nothing. A running daemon picks the database up by itself.
- **Stop:** SIGTERM or SIGINT. A game that has already exited is snapshotted
  first; then comes `stopped`, exit code 0. Allow it a few seconds before
  SIGKILL, which is safe for the store but may miss that snapshot. A second
  signal ends it at once.
- **One at a time:** the daemon holds the engine lock (`store.lock`) until it
  ends. A second `watch`, and `snapshot`, `restore`, `list`, `verify` and `gc`,
  fail with exit code 1 ("locked") meanwhile. To run one of them: stop the
  daemon, wait for it to exit, run the command, start the daemon again. A game
  that is running by then is noticed as if it had just started. `scan` and
  `override` work at any time.
- **Cannot run at all:** a single `fatal` line, exit code not 0.

## Events

Started; always the first line.

```json
{"v":1,"time":"2026-11-23T20:00:00Z","event":"ready","version":"0.1.0","pid":4242}
```

What is watched; after `ready` and whenever it changes. Reasons for `unwatched`:
`steam_cloud` (Steam already syncs it), `excluded` (by the user),
`not_detectable` (its processes cannot be recognised, e.g. custom games: back up
by hand), `not_found` (named on the command line).

```json
{"v":1,"time":"2026-11-23T20:00:01Z","event":"games","watched":[{"game":"tunic","title":"TUNIC"}],"unwatched":[{"game":"hades-ii","title":"Hades II","reason":"steam_cloud"}],"warnings":["/run/media/deck/SD: Steam library is offline"]}
```

A game was seen running, or all its processes are gone. A launcher handing over
to the game may produce an extra pair.

```json
{"v":1,"time":"2026-11-23T20:05:00Z","event":"game_started","game":"tunic","title":"TUNIC"}
{"v":1,"time":"2026-11-23T21:05:00Z","event":"game_stopped","game":"tunic","title":"TUNIC"}
```

After each `game_stopped`, unless the game starts again within the settle delay
(5 s), comes one of these three. `replaced` lists automatic snapshots that were
removed in favour of this one; `skipped` lists files that were not backed up
(e.g. symlinks). Reasons for `snapshot_skipped`: `unchanged`, `no_saves`,
`excluded`.

```json
{"v":1,"time":"2026-11-23T21:05:06Z","event":"snapshot_taken","game":"tunic","title":"TUNIC","snapshot":"01JDB","files":3,"bytes":40960,"replaced":["01JDA"],"skipped":[]}
{"v":1,"time":"2026-11-23T21:05:06Z","event":"snapshot_skipped","game":"tunic","title":"TUNIC","reason":"unchanged"}
{"v":1,"time":"2026-11-23T21:05:06Z","event":"error","scope":"snapshot","game":"tunic","kind":"offline","message":"offline: /run/media/deck/SD/saves"}
```

`error` never ends the daemon. Values of `scope`:

| scope | meaning | tried again |
|---|---|---|
| `snapshot` | automatic snapshot failed; the previous one is untouched | next exit of the game |
| `store` | the store could not be opened at start | next snapshot |
| `discovery` | looking for games failed; known games stay watched | within 10 minutes |
| `detection` | a game's state has been unknown for a minute, so it is treated as running | continuously |
| `cleanup` | replaced snapshots or unused data could not be removed | next snapshot, next day |
| `recovery` | an interrupted restore could not be recovered yet | next exit of the game |

`game` is null if the error is not about one game. `message` is for people.
`kind` is one of `io`, `disk_space`, `offline`, `integrity`, `locked`,
`changed`, `game_running`, `recovery_pending`, `not_found`, `invalid`, `parse`,
`ownership`, `root`, `other`.

An interrupted restore was recovered. `result.outcome` is `cleaned-up`,
`completed` or `rolled-back`; the latter has `preserved_as`, the snapshot that
holds what the game had written meanwhile, or null.

```json
{"v":1,"time":"2026-11-23T20:00:00Z","event":"recovered","game":"tunic","result":{"outcome":"rolled-back","preserved_as":"01JDC"}}
```

Sign of life, about every minute, with the ids of the games that are running.

```json
{"v":1,"time":"2026-11-23T20:06:00Z","event":"heartbeat","running":["tunic"]}
```

Orderly end; always the last line. Reasons: `signal`, `output_closed` (which
nobody will read).

```json
{"v":1,"time":"2026-11-23T22:00:00Z","event":"stopped","reason":"signal"}
```

Not an event of a running daemon, but the only line if it cannot run. `code` is
the exit code. `kind` `locked` means that another instance is running. A usage
error (exit code 2) prints no line at all.

```text
{"v":1,"time":"2026-11-23T20:00:00Z","event":"fatal","kind":"locked","code":1,"message":"locked: another SaveHarbour process is running"}
```
