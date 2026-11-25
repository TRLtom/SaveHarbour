# Submission checklist

State on 2026-11-25. **Done** is proven in this repository, **Partly** is built but
unproven, **Open** is not done. Accounts and payments cannot be seen from here, so
they are marked `[TOM]` and not assumed.

## Steam: account and clock

| Item | State |
|---|---|
| Steam Direct fee ($100) paid | `[TOM]` date: ____ |
| Tax, bank and identity checks (sole trader) | `[TOM]` |
| At least 30 days from fee to release | Earliest date: `[TOM]` fee date + 30 |
| Employment contract permits this (SCOPE §22) | `[TOM]` only seat and entity are in the decisions log |
| Name: trademark search; domains | `[TOM]` partly checked on 2026-11-23 |

## Steam: page

| Item | State |
|---|---|
| Text | Partly: `page.md`, with open `[TOM]` markers |
| Capsules, logo, library art | Open: brief in `capsule-brief.md` |
| Five screenshots of the product | Open: needs a Deck and the desktop app |
| Trailer | Open: `trailer.md` |
| Content survey, AI disclosure, support contact | `[TOM]` |
| Pricing entered | `[TOM]` decided, £4.99 |
| Store page review | Open: Valve says 3–5 business days; submit at least 7 business days ahead |
| Coming Soon public for at least 14 days (aim: 28) | Open. Live date: `[TOM]` |

## Steam: build

| Item | State |
|---|---|
| Engine, local backup and restore | Done in tests |
| Sync engine, remote backends | Partly: no CLI command or trigger; no real server |
| Panel conflict review | Partly: waits for a sync command |
| Desktop app | Open (D19–20) |
| Retention tiers and history | Open (D18) |
| Steamworks entitlement | Open |
| Launch wrapper, S6 test | Open |
| rclone pinned, checksummed, licence shipped | Open |
| Third-party notices, `cargo-deny` | Open |
| Manifest licence answer | `[TOM]` email the maintainer |
| Launches from Steam in game mode and desktop mode | Open |
| Device matrix | Open |
| Build review, submitted at least 7 business days ahead | Open |
| Release button | `[TOM]` pressed by hand; nothing releases by itself |

Both clocks run in parallel: **release ≥ max(fee + 30 days, Coming Soon + 14 days)**,
and both reviews must have passed. Confirm the numbers in Steamworks.

## Decky

| Item | State |
|---|---|
| Runs unprivileged | Done: no `root` flag |
| Build, tests, package | Done: `npm test`, `scripts/package-plugin.sh` |
| Backend contract on a Deck | Done on 2026-11-24 for the earlier backend; repeat, `main.py` has changed |
| Panel seen on a display | Open: `[TOM]` run each state on a Deck |
| Public source | `[TOM]` make the repository public |
| Licence | `[TOM]` LICENSE is MIT, `package.json` says BSD-3-Clause. Keep the template's notice if its files are used |
| `pnpm-lock.yaml`, lockfileVersion 9.0 | Open: the repository has npm's `package-lock.json` |
| Repository layout: plugin at root of a submodule | `[TOM]` ours is in `plugin/`; ask, or split the repository |
| Engine built from source in Decky's CI (`backend/`) | Open: `[TOM]` confirm current rule |
| Store image in `plugin.json` | Open |
| Link to the paid app allowed? | `[TOM]` ask in the Decky Discord first; no link exists in the panel |
| Pull request to the plugin database, testers on each branch | Open: review time unknown |

## Microsoft Defender

Only when a Windows build exists (after launch; decision 6).

| Item | State |
|---|---|
| Final, unpacked Windows binaries | Open |
| Scan with current definitions, keep the result | Open |
| Submit as software developer: <https://www.microsoft.com/en-us/wdsi/filesubmission> | `[TOM]` needs an account; record submission ids |
| Repeat for every release that changes the binaries | Open |
| Code signing | Decided: none for v1 |

## Sources

Read through search results on 2026-11-25, not page by page. Check again before
acting.

- [Release process](https://partner.steamgames.com/doc/store/releasing), [onboarding](https://partner.steamgames.com/doc/gettingstarted/onboarding), [Coming Soon](https://partner.steamgames.com/doc/store/coming_soon)
- [Store assets](https://partner.steamgames.com/doc/store/assets/standard), [library assets](https://partner.steamgames.com/doc/store/assets/libraryassets)
- [Decky: submitting](https://wiki.deckbrew.xyz/en/plugin-dev/submitting-plugins), [review](https://wiki.deckbrew.xyz/plugin-dev/review-and-testing)
