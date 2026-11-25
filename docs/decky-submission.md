# Decky plugin submission

What the Decky store review checks, what to write in the submission, and how to
test the plugin before sending it. `[TOM]` marks something only Tom can do.

The plugin is the free tier: it bundles the engine, needs no account, and no part
of the paid product. Nothing in the panel requires anything else to be installed.

## What review looks at

From the [Decky review and testing process](https://wiki.deckbrew.xyz/plugin-dev/review-and-testing)
and the [plugin addition template](https://github.com/SteamDeckHomebrew/decky-plugin-database/blob/main/.github/PULL_REQUEST_TEMPLATE/plugin_addition.md):

1. **The submodule exists.** `plugins/<name>` is a git submodule in
   `.gitmodules`, and the folder is really there.
2. **`package.json` is sane.** Package name follows npm rules, dependencies are
   real, and anything downloaded at runtime (`remote-binary`) is legitimate.
3. **`pnpm-lock.yaml` is `lockfileVersion: 9.0`.** CI checks this.
4. **The code is read.** Cursory glance for remote code and external resources,
   then for anything malicious or unintended that could harm a user.
5. **URLs are followed.** Any URL in the plugin is fetched and checked.
6. **No files outside the expected layout.** Config or data files that the
   plugin needs must be inside the plugin folder. A `defaults/` folder is for
   packaged defaults, not for things fetched later.
7. **No dead `backend/`, `assets/` or `defaults/` folders.** Unused ones are
   rejected; a bare `defaults/defaults.txt` is deleted. This plugin has none of
   them.
8. **The PR template is filled in**, with the testing variant chosen and the
   Yes/No backend questions answered.

Then it goes to the testing store, where a third party tests it on a real Deck
and comments on the PR.

## What our package contains

`scripts/package-plugin.sh` writes `SaveHarbour/` at the top of the zip:

```
SaveHarbour/
  plugin.json      name, author, flags [], api_version 1, publish.*
  package.json     version (read by the store and by Decky), dependencies
  main.py          Python backend, unprivileged
  dist/index.js    built panel
  bin/saveharbour  static engine (x86-64 musl)
  LICENSE          MIT
```

The top-level folder is required: the store's build reads
`unzip -p <zip> <plugin-dir>/package.json`, and Decky's installer extracts the
zip into `~/homebrew/plugins/` and then looks for a folder containing
`plugin.json`. Keep the folder name `SaveHarbour`.

`plugin.json` today:

- `flags: []` — **do not add `root`.** The plugin and the engine run as `deck`.
  Nothing in the product needs system-wide write access, and a root flag means
  the reviewer must trust every line with the whole machine.
- `api_version: 1`.
- `publish.image` is empty. `[TOM]` Put a stable https URL to a 512×512-ish
  image there before submitting; the store rejects a broken image URL and an
  empty one is not a submission image.

## Testing variant

The template asks three Yes/No backend questions. For this plugin:

| Question | Answer |
|---|---|
| Custom backend other than Python? | No — the backend is `main.py` |
| Third-party FOSS tool without statically linked dependencies? | No |
| Custom binary with **all** dependencies statically linked? | **Yes** — `bin/saveharbour` is `x86_64-unknown-linux-musl` |

That puts the plugin in the Python-plus-static-binary case: testers should run it
on **Stable or Beta**, not Preview. The release workflow proves the binary is
static (`file … | grep -q static`) and runs `--version` before packaging. If a
reviewer asks for Preview anyway, run it there too; it costs nothing and settles
the question rather than arguing about it.

## The submission

Open a PR against
[`SteamDeckHomebrew/decky-plugin-database`](https://github.com/SteamDeckHomebrew/decky-plugin-database)
using the **Plugin addition** template. Add the plugin as a submodule:

```sh
git submodule add https://github.com/TRLtom/<plugin-repo>.git plugins/SaveHarbour
git add .gitmodules plugins/SaveHarbour
```

`[TOM]` **This needs a repository whose root is the plugin**, not this monorepo's
`plugin/` folder: a submodule cannot point at a subdirectory. Two ways:

1. **Recommended:** create a plugin repository (e.g. `SaveHarbour-Decky` — a name
   to choose, it does not exist yet), copy the contents of `plugin/` to its root,
   and let its own CI build the zip. Keep this monorepo as the source and mirror
   on release.
2. Move the plugin to the root of this repository. That is a bigger change than
   this release chunk, and it would make the Rust workspace root ambiguous.

Until one of those exists, the store cannot install from source, but the
**install-from-URL path below works today**.

Also `[TOM]`:

- **Bump `plugin/package.json`'s version** for every submission. `scripts/stamp-version.sh`
  does it from the tag at release time; the PR must contain the bumped number.
- **Answer the AI question truthfully.** The template asks whether generative AI
  wrote a majority of the code. It is a yes/no question, not a sales pitch, and a
  wrong answer risks a ban. If the honest answer is "yes", say so and point at
  the engine's test suite; reviewers may still decline, and that is their call.
- **Test two other plugins** and comment links to those reports. Optional, but
  the PR is prioritised lower without it.
- **Fill in the summary** with what makes this different from save-sync plugins
  already on the store: it works offline, needs no account, and does not hook
  game launches.

## Submission text

Use this as the PR summary, adjusting the honest bits marked `[TOM]`:

> **SaveHarbour** backs up a game's saves when the game exits, and puts them back
> with a restore button. It is for people whose saves live on one device and who
> do not want an account or a cloud service. It runs entirely as `deck`, bundles
> its own static engine, and never touches a game that is running.
>
> Unlike cloud-save plugins, there is no sign-in and no server: backups go to a
> local folder by default. The panel only reads the engine's JSON output and its
> event stream; it makes no network requests of its own. The engine downloads the
> Ludusavi game list on `scan`, which a reviewer will see in the code and in this
> PR.
>
> The plugin is MIT-licensed and the engine is the same code as the command-line
> tool.

## Test it before submitting

Two paths; do both, in this order.

### 1. Install from a URL (proves the zip)

1. Build the zip on the machine that has the static engine:

   ```sh
   scripts/build-deck.sh
   (cd plugin && npm ci && npm run build)
   scripts/package-plugin.sh          # saveharbour-decky-v<ver>.zip
   ```

2. Put the zip somewhere with a **direct https link** — a GitHub release asset is
   simplest: `https://github.com/TRLtom/SaveHarbour/releases/download/v<ver>/saveharbour-decky-v<ver>.zip`.
   A link to a release page, or to a GitHub source archive, is not a direct link.

3. On the Deck: **Quick Access Menu → Decky → Settings (gear) → Developer →
   Install Plugin from URL**, paste the link, confirm.

4. Restart the plugin loader: **Settings → General → Restart Plugin Loader**
   (or `sudo systemctl restart plugin_loader` over SSH). A URL install does not
   always appear until the loader restarts.

5. Check the panel: the Save icon, the game list after `scan`, a manual backup,
   the automatic-backup toggle, and a restore with the confirmation.

6. Check the failure path: rename `~/homebrew/plugins/SaveHarbour/bin/saveharbour`
   and reopen the panel. It must say "Engine not installed", must not crash, and
   must not write anything. Rename it back.

7. Uninstall from the Decky settings, restart the loader, and confirm the panel
   is gone and the backup store in `~/.local/share/saveharbour` is untouched.

### 2. Install by hand (proves the layout)

```sh
scp saveharbour-decky-v<ver>.zip deck@<deck-ip>:/tmp/
ssh deck@<deck-ip>
mkdir -p ~/homebrew/plugins
unzip -q /tmp/saveharbour-decky-v<ver>.zip -d ~/homebrew/plugins
ls ~/homebrew/plugins/SaveHarbour/plugin.json
sudo systemctl restart plugin_loader
```

## Known gaps before a PR

| Gap | State |
|---|---|
| Plugin is not at a repository root (submodule needs one) | `[TOM]` create `SaveHarbour-Decky` or restructure |
| `pnpm-lock.yaml` present and `lockfileVersion: 9.0` | Done; `plugin/pnpm-lock.yaml` |
| `publish.image` | `[TOM]` needs a hosted image URL |
| Panel seen on a real Deck, every state | `[TOM]` the checklist in `docs/store/checklist.md` tracks this |
| Third-party test on Stable/Beta | `[TOM]` after the PR |
| AI-use answer | `[TOM]` answer truthfully in the template |

## Graceful degradation

The free tier is standalone: the zip ships the engine in `bin/`, so there is no
paid component to install and nothing to license. If the engine is missing or not
executable, `main.py` reports `engine_missing` / `engine_not_executable` and the
panel says "Engine not installed" — it does not start a daemon, does not write to
saves, and does not throw. That path is covered by `plugin/test/test_backend.py`.
