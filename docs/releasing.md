# Cutting a release

Releases are tag-driven and free: GitHub builds them, attaches the files, and
computes the checksums. There is no signing and no paid service in the path.

## 1. Tag

The tag is the version. Nothing else is edited by hand.

```sh
git tag v0.2.0          # or v0.2.0-rc.1 for a prerelease
git push origin v0.2.0
```

`.github/workflows/release.yml` runs on `v*`:

1. **checks** — fmt, clippy and tests on Ubuntu, exactly as CI. A tag cannot
   publish something that would have failed CI.
2. **version** — reads the tag, computes `0.2.0` (artifact names) and
   `0.2.0+g<sha>` (what the binary reports).
3. **linux-x86_64** — static musl build, proved static with `file`, smoke-tested
   with `--version`.
4. **linux-aarch64** — same, on an arm runner. Marked `continue-on-error`: if the
   runner or the build is unavailable, the release still publishes without it.
   It is called experimental everywhere because no device has run it.
5. **windows-x86_64** — MSVC build, zipped.
6. **decky-plugin** — takes the static engine from the Linux job, runs the
   plugin's own test suite, and packages `SaveHarbour/` into a zip.
7. **publish** — writes `SHA256SUMS` over every asset and creates the GitHub
   release. Prerelease tags get a prerelease, not a "latest".

Total build time is a few minutes; the Windows and arm jobs run in parallel with
the rest.

## 2. Version stamping

`scripts/stamp-version.sh` is the only thing that writes a version:

```sh
scripts/stamp-version.sh v0.2.0 1a2b3c4     # 0.2.0+g1a2b3c4
scripts/stamp-version.sh --print v0.2.0     # 0.2.0
scripts/stamp-version.sh --check v0.2.0 1a2b3c4
```

It rewrites two files:

- `Cargo.toml`, `[workspace.package] version` — so `saveharbour --version` prints
  `saveharbour 0.2.0+g1a2b3c4`. The sha is semver build metadata, which keeps
  Cargo happy.
- `plugin/package.json`, `version` — the Decky store reads this one and requires
  it to change for every submission.

`Cargo.lock` still carries the previous version, so release jobs build without
`--locked`. That is deliberate: the lock is updated in the runner's copy, never
committed. CI (the `check` job) still uses `--locked` on the unstamped tree.

## 3. What the release contains

| Asset | Notes |
|---|---|
| `saveharbour-<ver>-x86_64-unknown-linux-musl.tar.gz` | static; runs on any SteamOS |
| `saveharbour-<ver>-aarch64-unknown-linux-musl.tar.gz` | experimental; may be absent |
| `saveharbour-<ver>-x86_64-pc-windows-msvc.zip` | command line only |
| `saveharbour-decky-v<ver>.zip` | Decky plugin plus the static engine |
| `install.sh`, `install.ps1` | the installers themselves, so the download URL is versioned with the release |
| `SHA256SUMS` | one line per asset |

Unversioned aliases of each file are attached too, so
`https://github.com/TRLtom/SaveHarbour/releases/latest/download/<name>` works
without knowing the version. `scripts/install.sh` and `install.ps1` use those
aliases for "latest" and the versioned names for `--version`.

Not in a release, on purpose: the Tauri desktop app (it is not built here and
its bundles are not signed), and anything from the paid tier.

## 4. Check a release by hand

```sh
gh release download v0.2.0 --pattern SHA256SUMS
gh release download v0.2.0 --pattern '*.tar.gz'
sha256sum -c SHA256SUMS --ignore-missing
```

Or test the installers against a local directory, which is what the installers'
`--from` flag is for:

```sh
mkdir -p /tmp/rel
cp saveharbour-0.2.0-x86_64-unknown-linux-musl.tar.gz /tmp/rel/
(cd /tmp/rel && sha256sum saveharbour-0.2.0-x86_64-unknown-linux-musl.tar.gz > SHA256SUMS)
bash scripts/install.sh --version 0.2.0 --from /tmp/rel --prefix /tmp/try
/tmp/try/bin/saveharbour --version
```

A wrong checksum, a missing `SHA256SUMS` line, an archive without the binary, or
a binary that does not run all stop the installer before anything is moved. Each
of those paths is worth breaking on purpose once.

## 5. If something is wrong

- **Re-running:** delete the release and re-push a new tag; do not move a tag
  that people may have downloaded. If the tag itself is wrong, delete the tag
  (`git push --delete origin v0.2.0`) and create it again.
- **aarch64 missing:** check the job log. It is allowed to fail; the release is
  still valid, and `install.sh` refuses aarch64 without `--experimental`.
- **Decky zip missing the engine:** the `decky-plugin` job failed to unpack the
  Linux artifact; check the tar name matches the version it was given.
- **Checksums wrong after a manual upload:** never edit `SHA256SUMS` by hand. Let
  the publish job regenerate it from the files in `dist/`.

## 6. After the release

- `[TOM]` Update the Decky submission's `package.json` (the stamp already did it
  in the built zip) and open the store PR.
- `[TOM]` Replace the screenshot placeholder in `site/index.html`.
- The README's install section and both installers point at `latest`, so they
  need no edit per release.
