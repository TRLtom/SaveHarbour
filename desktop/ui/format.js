// Texts and small decisions. No DOM, so that node can test it.

export const n = (count, what) => `${count} ${what}${count === 1 ? "" : "s"}`;

export const ERRORS = {
  game_running: "The game is running, or SaveHarbour cannot tell whether it is. Close it and try again.",
  recovery_pending: "An earlier restore still has to be finished. Close the game and try again.",
  locked: "Another SaveHarbour is busy. Try again in a moment.",
  offline: "A folder is not available. Check that the drive is connected.",
  disk_space: "There is not enough free disk space.",
  integrity: "Stored data is damaged. Other backups are not affected.",
  credentials_rejected: "Your storage refused the credentials. Enter them again in Settings.",
  credentials_missing: "No credentials are stored. Enter them in Settings.",
  quota_exceeded: "Your storage is full. Downloads go on.",
  backend: "Your storage cannot be reached. SaveHarbour tries again by itself.",
  backend_unavailable: "Your storage cannot be used from this computer. Check that rclone is installed.",
  changed: "The save kept changing. Close the game and try again.",
  root: "SaveHarbour does not run as root.",
};

/** Headline and, if it says more, the engine's message. */
export function failure(f) {
  const text = ERRORS[f?.kind];
  const message = f?.message ?? "";
  return text ? { text, detail: message } : { text: message || "Something went wrong.", detail: "" };
}

export const GAME_STATE = {
  unknown: "Not synced yet",
  "in-sync": "Synced",
  pending: "Waiting to upload",
  running: "Running, or not known to be closed",
  "conflict-pending": "Choose a version",
  "no-saves": "Saves are not available",
  error: "Could not be synced",
};

export const TRIGGER = {
  exit: "Automatic",
  manual: "Manual",
  "pre-restore": "Before a restore",
  "conflict-loser": "Version not chosen",
  pull: "From another device",
};

export function watchText(watch) {
  switch (watch?.state) {
    case "on": return "Games are backed up when they close.";
    case "external": return "Another SaveHarbour on this computer backs up your games.";
    case "failed": return `Automatic backup is not running. ${failure(watch.error).text}`;
    default: return "Automatic backup is off.";
  }
}

/** One line about the backend. */
export function syncText(v) {
  if (!v.configured) return "Sync is not set up. Backups stay on this computer.";
  const pending = v.sync?.pending_uploads ?? 0;
  const count = pending ? `${pending} pending` : "";
  const join = (...parts) => parts.filter(Boolean).join(". ");
  if (v.paused) return join("Sync is paused", count) + ".";
  if (v.sync_blocked) return join(failure(v.sync_blocked).detail || failure(v.sync_blocked).text, count);
  if (!v.sync) return v.syncing ? "Syncing…" : "Waiting for the first sync.";
  if (v.sync.backend === "credentials-rejected") return join(count, ERRORS[v.sync.last_error] ?? ERRORS.credentials_rejected);
  if (v.sync.backend === "quota-exceeded") return join(count, ERRORS.quota_exceeded);
  if (v.sync.backend === "waiting") return join(count, ERRORS[v.sync.last_error] ?? ERRORS.backend);
  if (v.syncing) return join("Syncing…", count);
  return pending ? `${pending} pending.` : "Everything is synced.";
}

export function skewText(sync) {
  if (!sync?.skew_warning) return null;
  const min = Math.round(Math.abs(sync.skew_ms) / 60000);
  return `This computer's clock is off by about ${n(min, "minute")}. SaveHarbour asks you instead of choosing the newer save.`;
}

/** Newer side of a conflict, if both times are known and differ. Times are only
 * compared when this device's clock has been measured and is trusted. */
export function newer(sides, trusted) {
  if (!trusted) return null;
  const l = Date.parse(sides?.local?.last_played ?? "");
  const r = Date.parse(sides?.remote?.last_played ?? "");
  if (!isFinite(l) || !isFinite(r) || l === r) return null;
  return l > r ? "local" : "remote";
}

export function size(bytes) {
  if (!isFinite(bytes)) return "";
  const units = ["B", "kB", "MB", "GB"];
  let i = 0;
  while (bytes >= 1000 && i < units.length - 1) [bytes, i] = [bytes / 1000, i + 1];
  return `${i && bytes < 10 ? bytes.toFixed(1) : Math.round(bytes)} ${units[i]}`;
}

export function ago(iso, now = Date.now()) {
  const t = Date.parse(iso ?? "");
  if (!isFinite(t)) return "never";
  const min = Math.floor((now - t) / 60000);
  if (min < 1) return "just now";
  if (min < 60) return `${min} min ago`;
  if (min < 48 * 60) return `${Math.floor(min / 60)} h ago`;
  return `${n(Math.floor(min / 1440), "day")} ago`;
}

export function changesText(changes) {
  const count = (k) => changes.filter((c) => c.kind === k).length;
  const parts = [["add", "added"], ["replace", "replaced"], ["remove", "removed"]]
    .filter(([k]) => count(k))
    .map(([k, done]) => `${n(count(k), "file")} ${done}`);
  return parts.length ? parts.join(", ") : "No files would change.";
}

export function snapshotAllText(r) {
  const parts = [`${n(r.taken, "game")} backed up`];
  if (r.running.length) parts.push(`${r.running.length} skipped because running or not known to be closed`);
  if (r.failed.length) parts.push(`${r.failed.length} failed: ${r.failed.map(([g]) => g).join(", ")}`);
  return parts.join("; ") + ".";
}
