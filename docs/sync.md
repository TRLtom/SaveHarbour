# Sync from the command line

Two machines, one S3 bucket (MinIO on a home server here), no account anywhere
else. WebDAV works the same: see [the end](#webdav).

You need [rclone](https://rclone.org/install/) on both machines. SaveHarbour
finds it on `PATH`, or at `RCLONE_BIN`; it never downloads it, and does not read
your `rclone.conf`.

The output below is from a run against the test suite's stand-in for a server,
shortened and adapted (real titles, S3's capabilities). It has not been recorded against a real MinIO.

## 1. A bucket

Once, on the server or with any S3 client. SaveHarbour never creates buckets.

```sh
mc alias set home http://192.168.1.10:9000 admin <password>
mc mb home/saves
mc admin user add home saveharbour <secret key>
mc admin policy attach home readwrite --user saveharbour
```

## 2. The first machine

```console
deck$ saveharbour backend set s3 --endpoint http://192.168.1.10:9000 \
        --bucket saves --provider Minio --prefix deck
warning: http:// is not encrypted: others on the network can read saves
backend: s3
next: saveharbour backend login
deck$ saveharbour backend login --user saveharbour
secret access key:
credentials stored in the OS keyring
deck$ saveharbour backend test
s3: ok
atomic replace: yes
server-side move: no
server time: 2026-11-25T14:28:58Z
clock skew: +1 ms
```

`config.toml` only holds the *name* of the credentials. Without a usable keyring
they go to `credentials.toml` next to it, readable by you alone (on Windows: as
private as its folder), and `login` says so. In scripts, the secret is read from
stdin; it is never an argument, which other users could see:

```sh
saveharbour backend credential set --user saveharbour < secret.txt
```

Changing `--endpoint` means logging in again: a stored password is not sent to a
server it was not entered for.

Now push. Every game gets a line:

```console
deck$ saveharbour sync
tunic: pushed
hades-ii: skipped (running, or not known not to be)
```

Running games are never synced. For a game that cannot be recognised by its
processes (custom games), `--assume-not-running` is your word that it is closed;
it does not overrule a game that is seen running.

## 3. The second machine

The same `backend set` and `backend login`, then:

```console
desktop$ saveharbour sync
tunic: pulled (previous saves: 01M89HR6E0RYZJ0BX7YX3XC0CA)
desktop$ saveharbour devices
* d-32e96c8e…  Desktop  linux  last seen 2026-11-25T14:28:58Z  (this device)
  d-4f883858…  Deck  linux  last seen 2026-11-25T14:28:58Z
```

`saveharbour restore tunic <previous saves>` undoes a pull. The names come from
`name` in the `[device]` section of `config.toml`.

After a reinstall, `saveharbour devices adopt <id>` continues as the old device.
Not for an id that is still in use: that cannot be detected.

## 4. A conflict

Play on both machines without syncing in between, the second within two minutes
of the first, then sync one after the other:

```console
deck$ saveharbour sync --game tunic
tunic: pushed
desktop$ saveharbour sync --game tunic
tunic: conflict-pending (see `saveharbour conflict show tunic`)
```

Nothing was overwritten, and the exit code is 0: a conflict is not an error. Only
this game is paused.

With more than two minutes between them, the newer version wins by itself, if
both clocks are known to be right (two syncs or more). The line then names what
was archived:
`tunic: pulled (conflict: the other's is newer; archived 01M8…)`.

```console
desktop$ saveharbour conflict show tunic
tunic: both devices have new progress
local: Desktop [d-32e96c8e…]
  last played  2026-11-25T14:28:58.58Z
  files        1, 6 bytes
  changed      1 files since the last common version
  snapshot     01M89HR6JR3QZ5PFWJ5V4CCNNG
remote: [d-4f883858…]
  last played  2026-11-25T14:28:58.52Z
  files        1, 4 bytes
  changed      1 files since the last common version
  snapshot     01M89HR6GQNH02PWGG1BJCM7XF
choose: saveharbour conflict use tunic --side local|remote
```

## 5. Resolve it

```console
desktop$ saveharbour conflict use tunic --side remote
tunic: remote version kept, the other one is archived
Undo with: saveharbour restore tunic 01M89HR6MQMX9AA4FZX0F2A666
Tell the other devices with: saveharbour sync --game tunic
desktop$ saveharbour sync --game tunic
tunic: pushed
deck$ saveharbour sync --game tunic
tunic: up-to-date
```

`--device <id>` chooses by device instead of side. `conflict defer tunic` leaves
it pending. `conflict use` needs no network. The archived version is kept for at
least 90 days.

## When something is wrong

```console
desktop$ saveharbour doctor
ok    config       /home/me/.config/saveharbour/config.toml
ok    store        /home/me/.local/share/saveharbour/store is writable
ok    disk         120034 MB free
ok    lock         free
ok    watch        not running
ok    backend      s3
ok    keyring      available
ok    credentials  in the OS keyring
FAIL  rclone       storage backend unavailable: rclone was not found; install it, or set RCLONE_BIN to its path
skip  connection   needs credentials and rclone
ok    last sync    2026-11-25T14:28:58Z: no errors
1 failed, 0 warnings
```

`doctor` exits with 1 if a check failed, else 0. `--verbose` makes every command
report on stderr what it asks of the backend. Neither shows secrets. No command
writes a log file.

## For scripts

Outcomes in `sync --json`, `games[].outcome`: `pushed`, `pulled`, `up-to-date`,
`conflict-pending`, `skipped`, `failed`; the last two have a `reason` for people.
`status` is the engine's own view. Exit codes of `sync`:

| code | meaning |
|---|---|
| 0 | done; games may have been skipped or wait for a choice |
| 1 | a game failed, or the backend holds something unusable |
| 2 | not set up, or no such game |
| 20 | backend unreachable, or no rclone |
| 21 | credentials missing or rejected |
| 30 | damaged data |
| 40 | disk or backend full |
| 130 | interrupted by a signal |

If the backend fails, the local snapshots are still taken, and the next sync
catches up. While `sync` transfers, other commands get `locked` (exit code 1),
and `watch` can miss the snapshot of a game that exits meanwhile; the next sync
takes it.

## WebDAV

```sh
saveharbour backend set webdav --vendor nextcloud \
  --endpoint https://cloud.example/remote.php/dav/files/me --prefix saves
saveharbour backend login --user me      # an app password
```

`saveharbour backend set local` ends syncing. The credentials stay in the keyring.
