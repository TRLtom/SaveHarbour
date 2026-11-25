# Steam store page

`[TOM]` marks a decision or a claim that needs evidence before publishing. Remove
every marker before pasting into Steamworks. Evidence is listed at the end.

This describes the paid app **as scoped for v1**. Sync has an engine but no
command, daemon trigger or desktop app yet. Do not publish a line whose evidence
is still open.

## Short description (limit 300 characters)

> SaveHarbour backs up your game saves when you stop playing and syncs them between your devices through storage you choose: a folder, WebDAV or S3-compatible. If two devices have new progress, it keeps both versions. No account and no subscription.

`[TOM]` Approve the wording, and "no subscription" as a permanent promise (SCOPE §5).

## Long description

### What it does

- Finds the saves of installed games from Steam, Heroic and Lutris, including
  games that run through Proton. `[TOM]` field evidence per launcher.
- Backs a game up after it closes, if its saves have changed.
- Keeps a history of versions, so that you can go back to an earlier one.
  `[TOM]` tiered history is not built (D18).
- Syncs saves between your devices through a folder, WebDAV or S3-compatible
  storage that you provide. `[TOM]` not run against a real server yet.
- Backs up the current save before every restore, so that a restore can be undone.
- Does not write to a game's saves when the game is running, or when it cannot
  tell whether it is.

### Why saves get lost

Steam Cloud covers Steam games whose developers have turned it on. Other games
keep their saves on one device. Copying them by hand works until an old copy
replaces a newer one, a device is reinstalled, or a save is damaged and the only
copy with it.

### How it works

1. **Find.** SaveHarbour looks up where games keep their saves, using the
   community-maintained Ludusavi manifest. You can add or correct locations.
   `[TOM]` ask the maintainer and settle the PCGamingWiki licence question (SCOPE §18).
2. **Back up.** When a game has closed, changed saves are stored on your device
   first. Unchanged files are not stored again.
3. **Sync.** New backups are copied to your storage. If it cannot be reached,
   they wait and are copied later.
4. **Choose.** If two devices have new progress, SaveHarbour keeps the newer
   version when both clocks can be trusted and the times differ clearly.
   Otherwise it asks. The other version is archived for at least 90 days. You can
   carry on playing while a choice is open.

Your storage sees your saves as they are: SaveHarbour does not encrypt them in
this version. `[TOM]` approve saying so on the page; recommended.

### Free and paid

| | Free | This app |
|---|---|---|
| Find, back up and restore saves | Yes | Yes |
| Automatic backup when a game closes | Yes | Yes |
| Safety backup before every restore | Yes | Yes |
| Local folder, SD card or mounted share | Yes | Yes |
| Automatic backups kept per game | The latest | Version history |
| Sync between devices, with a choice between versions | No | Yes |
| WebDAV and S3-compatible storage | No | Yes |
| Desktop app | No | Yes |

The free edition is the Decky plugin for Steam Deck and the command-line tool.
One purchase, no subscription.

`[TOM]` Confirm the free column. Today the free engine also keeps every manual
backup, plus safety backups for 30 days; "The latest" is about automatic ones only.
`[TOM]` Sync and the remote backends are in the MIT repository (DEVIATIONS,
D14–D17), while SCOPE §15 has them closed. Decide before publishing this table.
`[TOM]` Check that naming a free edition outside Steam is acceptable on the page.

### Supported devices

- Steam Deck with SteamOS 3. `[TOM]` LCD and OLED device-matrix results (SCOPE §17).
- Linux on x86-64. `[TOM]` name only distributions that were tested.
- Windows is planned after launch. `[TOM]` keep only with a date you can meet;
  otherwise delete this line. Do not tick Windows in Steamworks.

Not supported in this version: macOS, ARM, consoles, saves kept in the Windows
registry, and emulator profiles. `[TOM]` profiles (FR-3) are in scope but not built.
Emulator saves can be added by hand as a custom location.

### FAQ

**Do I need an account?**
No. You need your own storage for sync. Local backups need nothing else.

**What does SaveHarbour send?**
There is no telemetry. It downloads the game list. If you set up sync, it talks to
the storage you chose. `[TOM]` re-check once Steamworks is integrated.

**Can it overwrite my progress?**
A restore or an incoming sync replaces the save on the device. Both make a backup
of the current save first and stop if that fails. No software is free of faults;
keep another copy of anything you cannot lose.

**What if both devices were offline?**
Both versions are kept. See "Choose" above.

**Does it work with Steam Cloud games?**
Yes, they are backed up too. You can exclude a game. Two services syncing the same
save can get in each other's way. `[TOM]` decide whether *sync* (not backup) should
skip Steam Cloud games by default.

**Can it delay a game's launch?**
The Decky plugin does not take part in launching games. `[TOM]` extend this to the
app only when the optional launch wrapper and its S6 test exist.

**Where are my storage credentials kept?**
In the system keyring, or, if there is none, in a file that only your user can read.

**What happens if I stop using it?**
Backups stay in your folder or storage. The free edition reads local ones.

**Is the code open?**
The engine and the Decky plugin are open source (MIT). `[TOM]` the repository must
be public, and the plugin's package.json still says BSD-3-Clause.

### System requirements

| | Minimum |
|---|---|
| OS | SteamOS 3 or x86-64 Linux `[TOM]` versions tested |
| Processor | x86-64 `[TOM]` measure |
| Memory | `[TOM]` measure. Looking for games briefly needs about 400 MB; the target for the idle daemon is 60 MB (FR-20) |
| Storage | 500 MB free is required to make a backup, plus room for the backups. App size: `[TOM]` |
| Network | For the first game list, and for sync |
| Other | Own WebDAV or S3-compatible storage, or a shared folder, for sync |

## Page settings

- Price: £4.99 / $5.99 / €5.49, no launch discount (decided).
- Category: `[TOM]` confirm the software category offered in Steamworks.
- Languages: English. `[TOM]`
- Support contact and URL: `[TOM]`
- Content survey, including the AI disclosure: `[TOM]` answer truthfully for code,
  art and text.
- Trademarks: use "Steam Deck" descriptively only; no Valve logos.

## Evidence

| Claim | Evidence | State |
|---|---|---|
| Not written while running | S2 tests | Done in tests; field audit open |
| Restore can be undone | S3 tests | Done |
| Local first, uploads wait | S10 tests | Done in tests |
| Both versions kept, 90 days | S14 and S11 tests | Done in tests |
| Back up after exit | D9 tests, Deck spike | `[TOM]` file the Deck log |
| Works with named launchers | SCOPE §17 matrix | Open |
| WebDAV and S3 | `real_rclone_conforms`, run by hand | Open |
| Two-device sync on hardware | Deck and second device | Open |
| Panel on a Deck | Never seen on a display | Open |
| Credentials | `tests/credentials.rs` | Done in tests |
