/** Every word the panel shows. Edit copy here; nothing else needs to change. */

const n = (count: number, one: string, many = `${one}s`) =>
  `${count} ${count === 1 ? one : many}`;

export type ErrorText = { title: string; body: string };

/** By the engine's error kind; `other` is used for kinds not listed. */
const errors: Record<string, ErrorText> = {
  engine_missing: {
    title: "Engine not installed",
    body: "The SaveHarbour engine is missing from the plugin folder. Reinstall the plugin. Your saves and backups are not affected.",
  },
  engine_not_executable: {
    title: "Engine cannot be run",
    body: "The engine file is there but is not allowed to run. Reinstall the plugin.",
  },
  backend: {
    title: "Storage is not answering",
    body: "SaveHarbour will try again by itself. Backups on this device carry on.",
  },
  backend_unavailable: {
    title: "Storage cannot be used here",
    body: "A part needed to reach your storage is missing on this device. Backups on this device carry on.",
  },
  credentials_rejected: {
    title: "Storage sign-in rejected",
    body: "Your storage refused the saved credentials, so syncing has stopped. Update them in Desktop Mode. Backups on this device carry on.",
  },
  credentials_missing: {
    title: "Storage sign-in missing",
    body: "No credentials are saved for your storage. Add them in Desktop Mode. Backups on this device carry on.",
  },
  quota_exceeded: {
    title: "Storage is full",
    body: "Uploads have stopped because your storage has no room left. Free some space, then sync again. Backups on this device carry on.",
  },
  disk_space: {
    title: "Not enough disk space",
    body: "Free some space on this device and try again.",
  },
  game_running: {
    title: "Game may be running",
    body: "Close the game and try again. If it is closed already, SaveHarbour cannot tell for this game; use the command line in Desktop Mode.",
  },
  locked: {
    title: "SaveHarbour is busy",
    body: "Another SaveHarbour task is running. Wait a moment and try again.",
  },
  integrity: {
    title: "Backup is damaged",
    body: "Stored data did not pass its check.",
  },
  offline: {
    title: "Folder not available",
    body: "The folder cannot be reached. If it is on an SD card or another drive, check that it is connected.",
  },
  recovery_pending: {
    title: "Interrupted restore",
    body: "An earlier restore still has to be finished. Close the game and press Refresh.",
  },
  changed: {
    title: "Save changed meanwhile",
    body: "The save kept changing, so SaveHarbour stopped. Close the game and try again.",
  },
  excluded: {
    title: "Game is excluded",
    body: "This game is set not to be backed up.",
  },
  several: {
    title: "Installed more than once",
    body: "This game has saves in several places, so SaveHarbour will not guess. Use the command line in Desktop Mode.",
  },
  not_found: {
    title: "Not found",
    body: "The game or backup is no longer there. Press Refresh.",
  },
  root: {
    title: "Wrong user",
    body: "SaveHarbour does not run as root. Reinstall the plugin.",
  },
  ownership: {
    title: "Files belong to another user",
    body: "SaveHarbour stopped so that file ownership is not lost.",
  },
  parse: {
    title: "Unexpected answer",
    body: "Something could not be read. Press Refresh; if it stays, reinstall the plugin.",
  },
  io: { title: "File error", body: "A file could not be read or written." },
  timeout: {
    title: "No answer",
    body: "The engine took too long. Check the latest backup before trying again.",
  },
  no_backend: {
    title: "Plugin backend not responding",
    body: "Restart Decky or the Deck. Your saves and backups are not affected.",
  },
  unsupported: {
    title: "Not available yet",
    body: "This version of the plugin cannot do that. Nothing was changed.",
  },
  other: { title: "Something went wrong", body: "The engine reported a problem." },
};

export const copy = {
  name: "SaveHarbour",
  /**
   * One link, at the bottom of the panel. It never blocks or nags. [TOM] point
   * this at the hosted landing page's support anchor when that exists.
   */
  support: {
    title: "About",
    link: "Support development",
    url: "https://github.com/TRLtom/SaveHarbour#support-development",
  },
  errors,
  unknown: "Not known",
  refresh: "Refresh",
  status: {
    loading: "Checking the engine…",
    slow: "This is taking longer than usual.",
    noEngine: "Automatic backup needs the engine.",
    running: "On. Saves are backed up a few seconds after a game closes.",
    stopped: "Off. Games are not backed up when they close.",
    start: "Turn on automatic backup",
    stop: "Turn off automatic backup",
    working: "Working…",
    died: "Automatic backup has stopped",
    diedBody: "It ended unexpectedly. Games are not being backed up. Turn it on again to restart it.",
    diedLocked: "Another SaveHarbour is already watching on this device. Stop that one first.",
  },
  sections: {
    automatic: "Automatic backup",
    sync: "Sync",
    games: (count: number | null) => (count === null ? "Games" : `Games (${count})`),
  },
  games: {
    loading: "Looking for games…",
    slow: "Still looking. The first time, the game list has to be downloaded, which can take a few minutes on a slow connection.",
    unreachable: "The list will load when the plugin backend answers again.",
    stale: "This list may be out of date.",
    empty: "No games with saves found",
    emptyNoList: "The game list has not been downloaded yet. Connect to the internet and press Refresh.",
    emptyOffline: "A game library is not available. Check that your SD card or drive is connected, then press Refresh.",
    emptyNothing: "None of your installed games has a save that SaveHarbour recognises yet. Play one until it saves, close it, then press Refresh.",
    warnings: (count: number) => `${n(count, "problem")} while looking for games`,
    historyFailed: "Backup history unavailable",
    damaged: (count: number) => `${n(count, "backup")} cannot be read`,
    damagedBody: "The other backups are not affected.",
  },
  row: {
    loading: "Checking…",
    noBackup: "No backup yet",
    historyUnknown: "Backups not known",
    steamCloud: "Steam Cloud may also sync this game",
    excluded: "Excluded from backup",
    registry: "Settings in the Windows registry are not backed up",
    unavailable: "Saves cannot be reached",
    backup: "Back up",
    restore: "Restore",
    undo: "Undo restore",
    confirmRestore: "Restore now",
    cancel: "Cancel",
    working: "Working…",
    confirm: (when: string) => `Replace the current save with the backup from ${when}? The current save is backed up first.`,
    confirmUndo: (when: string) => `Put back the save from before the last restore (${when})? The current save is backed up first.`,
    backedUp: (files: number | null) => files === null ? "Backed up" : `${n(files, "file")} backed up`,
    skipped: (count: number) => `${n(count, "file")} could not be included`,
    restored: "Restored. The previous save was backed up first.",
  },
  sync: {
    inSync: "Everything is synced.",
    pending: (count: number) => `${n(count, "backup")} waiting to upload`,
    waiting: "Waiting for your storage. SaveHarbour will try again by itself.",
    skew: "This device's clock is wrong",
    skewBody: "It is off by more than five minutes. SaveHarbour will ask you instead of choosing the newer save.",
    failed: "Sync status unavailable",
    failedBody: "Backups on this device carry on.",
    gameErrors: (count: number) => `${n(count, "game")} could not be synced`,
  },
  conflict: {
    badge: "Choose a save",
    banner: (count: number) => `${n(count, "game")} with two versions`,
    bannerBody: "You can keep playing. Sync for these games waits until you choose.",
    toast: "Both devices have new progress. Choose which to keep when you like.",
    intro: "Both devices have new progress. The version you do not choose is kept and can be restored.",
    review: "Review",
    thisDevice: "This device",
    otherDevice: "Other device",
    use: (device: string) => `Use ${device}'s`,
    useThis: "Use this device's",
    useOther: "Use the other device's",
    useNewer: (device: string) => `Use ${device}'s (newer)`,
    later: "Decide later",
    lastPlayed: "Last played",
    /** When the time has not been corrected for that device's clock. */
    lastPlayedRaw: "Saved (by that device's clock)",
    contents: "Files",
    changed: "Changed since last sync",
    files: (count: number, size: string) => `${n(count, "file")}, ${size}`,
    fileCount: (count: number) => n(count, "file"),
    missing: "Details of these versions are not available. Nothing is lost; you can decide later.",
    resolved: "Choice saved. The other version was kept.",
    unsupported: "Choosing is not available in this version of the plugin. Both versions are kept.",
  },
  toast: {
    backedUp: (game: string) => `Backed up ${game}`,
    failed: (title: string, game: string | null) => (game ? `${game}: ${title}` : title),
    recovered: (game: string) => `${game}: an interrupted restore was repaired`,
    aGame: "a game",
  },
  ago: {
    unknown: "at an unknown time",
    now: "just now",
    minutes: (m: number) => `${m} min ago`,
    hours: (h: number) => `${h} h ago`,
    days: (d: number) => n(d, "day") + " ago",
  },
};
