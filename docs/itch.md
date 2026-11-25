# itch.io page

Copy for an itch.io project page. Every claim here matches what the released
files do today. `[TOM]` marks something Tom has to do before the page goes live.

## Page settings

| Field | Value |
|---|---|
| Title | SaveHarbour |
| Project URL | `[TOM]` e.g. `trl.itch.io/saveharbour` — check availability |
| Classification | Game asset / Tool (itch has no "save manager"; Tool is closest) |
| Kind of project | Downloadable |
| Pricing | Free, no minimum (see "Pricing" below) |
| Platforms | Linux (including SteamOS). Windows marked "in development" |
| Release status | Released for the free build; paid build "in development" |
| Tags | `save-game`, `backup`, `steam-deck`, `linux`, `utility`, `open-source` |
| Cover image | `[TOM]` 630×500 recommended; reuse the store capsule when it exists |
| Screenshots | `[TOM]` at least two from a real Deck; one of the panel, one of a restore |
| Trailer | `[TOM]` optional; see `docs/store/trailer.md` |
| Support link | `[TOM]` GitHub issues URL once the repository is public |

## Short description

itch shows this in listings, so it has to survive being read out of context.
About 180 characters:

> Backs up your game saves when you stop playing and puts them back safely.
> Steam Deck and Linux. Free, open source, no account.

## Long description

> **Your saves, kept.**
>
> SaveHarbour watches the games you have installed and backs up their saves when
> you stop playing. If a save is damaged, or a game loses it, put an earlier one
> back — SaveHarbour stores the current save first, so the restore itself can be
> undone.
>
> **What it does**
>
> - Finds saves for Steam, Heroic and Lutris games, including games that run
>   through Proton, using the community-maintained Ludusavi list.
> - Backs a game up after it closes, if its saves changed.
> - Never touches a game that is running. If it cannot tell whether a game is
>   running, it asks instead of guessing.
> - Verifies every backup, and can check the whole store on demand.
> - Runs as you, not as root. No service to install, no daemon you cannot stop.
>
> **On a Steam Deck**
>
> The free download includes the Decky plugin: a panel in the Quick Access Menu
> with your games, when each was last backed up, and a restore button. It does
> not hook into launching games, so it cannot slow one down.
>
> **On Linux**
>
> The same engine as a command-line tool: `scan`, `watch`, `snapshot`, `restore`,
> `verify`, `gc`. Backups live in `~/.local/share/saveharbour/store` unless you
> point them somewhere else.
>
> **What it does not do**
>
> - No account, no cloud of ours, no telemetry.
> - Sync between devices is not in this download. It is planned for the paid
>   version, which is not on sale yet.
> - Windows builds are provided for the command line and tested in CI, but have
>   not had a hardware pass. The desktop app has no Windows build yet.
>
> **Free and open source**
>
> The engine and the Decky plugin are MIT-licensed. Source and releases:
> `[TOM]` github.com/TRLtom/SaveHarbour (make the repository public first).
>
> If you want to help with the time it takes, there is a support link on the
> project page. Donations do not unlock anything; the paid version, when it
> ships, is a one-off purchase.

## Pricing

Two options, and only one of them is honest today:

1. **Now: free project, no minimum.** The download is the engine and the Decky
   plugin. Donations go through the link in the description (Ko-fi), not through
   itch's "name your own price" — a payment on itch is a purchase, and it should
   not look like an unlock.
2. **Later: a second, paid project** for the desktop app and sync, at £4.99
   (matching the planned Steam price). itch lets a project be priced in GBP.
   `[TOM]` Do not create it until the paid build exists and has been run on real
   hardware; itch requires the file to be uploadable at publish time.

`[TOM]` Decide whether the paid build is a separate project or the same project
with a paid tier. Separate is simpler: the free page stays free, and nobody can
mistake a donation for a licence.

## What the free download includes

| File | Contents |
|---|---|
| `saveharbour-<ver>-x86_64-unknown-linux-musl.tar.gz` | `saveharbour` (static), `LICENSE`, `README.md` |
| `saveharbour-decky-v<ver>.zip` | Decky plugin: `plugin.json`, `main.py`, `dist/index.js`, `bin/saveharbour`, `LICENSE` |
| `saveharbour-<ver>-x86_64-pc-windows-msvc.zip` | `saveharbour.exe`, `LICENSE`, `README.md` |
| `SHA256SUMS` | SHA-256 of every file above |

The aarch64 Linux build is experimental and should be marked as such on the page
if it is uploaded at all.

`[TOM]` itch shows file sizes; fill them in after the first release build, and
keep the assets in one "release" so updates replace them.

## Revenue share and payouts

- itch's default share is **10%** of each sale; the creator can adjust it. At
  10%, a £4.99 sale leaves about £4.49 before payment fees. `[TOM]` Check the
  current rate in the project's revenue settings before pricing.
- Payouts need a **$5 minimum**, and itch supports a **"direct to you"** option
  where the money goes straight to your own payment account rather than sitting
  in an itch balance. `[TOM]` Choose one before the first sale and put the tax
  records somewhere you will find them (see `docs/support.md`).
- Steam, for comparison, takes **30%** and charges a **$100 recoupable per-app
  fee**. itch is the cheaper shop for a small paid app; Steam is where the Deck
  audience looks. Nothing stops both existing.

## Before publishing

- [ ] `[TOM]` Make the GitHub repository public, or the source link and the
      "open source" claim are both wrong.
- [ ] `[TOM]` Upload the real release zip and tar, not a source archive.
- [ ] `[TOM]` Take the screenshots on a Deck; no mock-ups.
- [ ] `[TOM]` Create the itch account, project and payout method.
- [ ] `[TOM]` Add the support link and check it does not look like a price.
- [ ] `[TOM]` Read the page once as a buyer: nothing on it should imply sync is
      included in the free download.
