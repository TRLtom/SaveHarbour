/** What to show for a state. Pure: the components only lay this out. */

import { copy } from "./copy.js";
import { uiOf, type Confirm, type Note, type State } from "./state.js";
import type { Conflict, Failure, Side, Snapshot, SyncGame } from "./wire.js";

export type Tone = "info" | "warning" | "error";
export type Banner = { key: string; tone: Tone; title: string; body: string; detail: string | null };

export type CardView = { choice: "local" | "remote"; device: string; lines: Array<{ label: string; value: string }>; button: string; preferred: boolean };
export type ReviewView = { game: string; title: string; intro: string; missing: string | null; cards: [CardView, CardView]; disabled: boolean; blocked: string | null; note: string | null; noteTone: Tone };
export type RowView = {
  key: string;
  game: string;
  title: string;
  when: string;
  hints: string[];
  badge: string | null;
  canBackup: boolean;
  restore: Confirm | null;
  undo: Confirm | null;
  backupLabel: string;
  confirm: { text: string; action: Confirm } | null;
  note: string | null;
  noteTone: Tone;
};
export type PanelView = {
  badge: number;
  automatic: { text: string; button: string; enabled: boolean; turnOn: boolean };
  banners: Banner[];
  sync: { text: string; waitingGames: Array<{ game: string; title: string }> } | null;
  games: { title: string; message: { title: string | null; body: string } | null; rows: RowView[]; canRefresh: boolean };
  review: ReviewView | null;
};

export function ago(iso: string | null, now: number): string {
  const then = iso === null ? NaN : Date.parse(iso);
  if (!isFinite(then)) return copy.ago.unknown;
  const mins = Math.max(0, Math.floor((now - then) / 60000));
  if (mins < 1) return copy.ago.now;
  if (mins < 60) return copy.ago.minutes(mins);
  if (mins < 60 * 24) return copy.ago.hours(Math.floor(mins / 60));
  return copy.ago.days(Math.floor(mins / (60 * 24)));
}

export function size(bytes: number): string {
  const units = ["B", "kB", "MB", "GB"];
  let v = bytes;
  let i = 0;
  while (v >= 999.5 && i < units.length - 1) {
    v /= 1000;
    i++;
  }
  return `${i === 0 || v >= 99.5 ? Math.round(v) : v.toFixed(1)} ${units[i]}`;
}

export function errorText(e: Failure) {
  const known = Object.prototype.hasOwnProperty.call(copy.errors, e.kind);
  return copy.errors[known ? e.kind : "other"];
}

/** Details help where the copy cannot say what happened. */
const VAGUE = new Set(["other", "io", "parse", "integrity", "offline", "root", "ownership", "backend"]);
function detailOf(e: Failure): string | null {
  const vague = VAGUE.has(e.kind) || !Object.prototype.hasOwnProperty.call(copy.errors, e.kind);
  return vague && e.detail ? e.detail.slice(0, 300) : null;
}

function errorBanner(key: string, tone: Tone, e: Failure, title?: string): Banner {
  const t = errorText(e);
  const body = title ? `${t.title}. ${t.body}` : t.body;
  return { key, tone, title: title ?? t.title, body, detail: detailOf(e) };
}

function noteText(note: Note | null): string | null {
  if (!note) return null;
  switch (note.kind) {
    case "backed-up": {
      const text = copy.row.backedUp(note.done.files);
      return note.done.skipped ? `${text}. ${copy.row.skipped(note.done.skipped)}.` : text;
    }
    case "restored":
      return copy.row.restored;
    case "resolved":
      return copy.conflict.resolved;
    case "failed": {
      const t = errorText(note.error);
      const detail = detailOf(note.error);
      return `${t.title}. ${t.body}${detail ? ` (${detail})` : ""}`;
    }
  }
}
const noteTone = (note: Note | null): Tone => (note?.kind === "failed" ? "error" : "info");

const time = (s: Snapshot) => {
  const t = s.createdAt === null ? NaN : Date.parse(s.createdAt);
  return isFinite(t) ? t : -Infinity;
};

/** Newest ordinary backup, and the safety copy if a restore came after it. */
export function pick(list: Snapshot[]): { backup: Snapshot | null; undo: Snapshot | null } {
  const sorted = [...list].sort((a, b) => {
    const [x, y] = [time(a), time(b)];
    return x === y ? 0 : x - y;
  });
  const last = (keep: (s: Snapshot) => boolean) => sorted.filter(keep).pop() ?? null;
  const backup = last((s) => s.trigger !== "pre-restore" && s.trigger !== "conflict-loser");
  const undo = last((s) => s.trigger === "pre-restore");
  return { backup, undo: undo && (!backup || sorted.indexOf(undo) > sorted.indexOf(backup)) ? undo : null };
}

const conflicts = (s: State): SyncGame[] => s.sync.data?.games.filter((g) => g.conflict || g.state === "conflict-pending") ?? [];

function card(
  choice: "local" | "remote",
  side: Side,
  snapshot: Snapshot | undefined,
  newer: boolean,
  now: number,
): CardView {
  const device =
    side.device ?? (choice === "local" ? copy.conflict.thisDevice : copy.conflict.otherDevice);
  const files = side.files ?? snapshot?.files ?? null;
  const bytes = side.bytes ?? snapshot?.bytes ?? null;
  const normalised = side.lastPlayed !== null && isFinite(Date.parse(side.lastPlayed));
  const raw = snapshot?.createdAt ?? null;
  const contents =
    files === null ? copy.unknown : bytes === null ? copy.conflict.fileCount(files) : copy.conflict.files(files, size(bytes));
  return {
    choice,
    device,
    lines: [
      normalised
        ? { label: copy.conflict.lastPlayed, value: ago(side.lastPlayed, now) }
        : raw !== null && isFinite(Date.parse(raw))
          ? { label: copy.conflict.lastPlayedRaw, value: ago(raw, now) }
          : { label: copy.conflict.lastPlayed, value: copy.unknown },
      { label: copy.conflict.contents, value: contents },
      { label: copy.conflict.changed, value: side.changed === null ? copy.unknown : copy.conflict.fileCount(side.changed) },
    ],
    button: newer
      ? copy.conflict.useNewer(device)
      : side.device !== null
        ? copy.conflict.use(device)
        : choice === "local"
          ? copy.conflict.useThis
          : copy.conflict.useOther,
    preferred: newer,
  };
}

/** Only normalised times say which is newer; a raw clock may be wrong. */
function newerSide(c: Conflict): "local" | "remote" | null {
  const [l, r] = [c.sides.local.lastPlayed, c.sides.remote.lastPlayed].map((t) => (t === null ? NaN : Date.parse(t)));
  if (!isFinite(l) || !isFinite(r) || l === r) return null;
  return l > r ? "local" : "remote";
}

function review(s: State, now: number): ReviewView | null {
  const g = conflicts(s).find((g) => g.id === s.review);
  if (!g) return null;
  const c = g.conflict;
  if (!c) return null;
  const find = (id: string) => s.history.data?.snapshots.find((x) => x.game === g.id && x.id === id);
  const newer = newerSide(c);
  const ui = uiOf(s, g.id);
  const local = card("local", c.sides.local, find(c.local), newer === "local", now);
  const remote = card("remote", c.sides.remote, find(c.remote), newer === "remote", now);
  const unknown = [local, remote].every((x) => x.lines.every((l) => l.value === copy.unknown));
  const failed = ui.note?.kind === "failed" ? ui.note : null;
  const unsupported = failed?.error.kind === "unsupported";
  return {
    game: g.id,
    title: g.title,
    intro: copy.conflict.intro,
    missing: unknown ? copy.conflict.missing : null,
    cards: [local, remote],
    disabled: ui.busy !== null || unsupported || s.status.data?.engine !== "ok",
    blocked: unsupported ? copy.conflict.unsupported : null,
    note: unsupported ? null : ui.busy ? copy.row.working : noteText(failed),
    noteTone: noteTone(failed),
  };
}

function rows(s: State, now: number): RowView[] {
  const pending = new Set(conflicts(s).map((g) => g.id));
  const engine = s.status.data?.engine === "ok";
  const known = s.history.data !== null;
  return (s.library.data?.games ?? []).map((g, i) => {
    const ui = uiOf(s, g.id);
    const { backup, undo } = pick(s.history.data?.snapshots.filter((x) => x.game === g.id) ?? []);
    const excluded = g.flags.includes("excluded");
    const usable = engine && !ui.busy && !excluded && g.error === null;
    const hints: string[] = [];
    if (g.error !== null) hints.push(`${copy.row.unavailable}: ${g.error}`);
    if (excluded) hints.push(copy.row.excluded);
    if (g.flags.includes("steam-cloud")) hints.push(copy.row.steamCloud);
    if (g.flags.includes("registry-unsupported")) hints.push(copy.row.registry);
    const confirmed = s.history.data?.snapshots.find((x) => x.id === ui.confirm?.snapshot && x.game === g.id);
    const confirm =
      ui.confirm && confirmed && usable
        ? {
            text: (ui.confirm.op === "undo" ? copy.row.confirmUndo : copy.row.confirm)(ago(confirmed.createdAt, now)),
            action: ui.confirm,
          }
        : null;
    return {
      key: `${g.id}/${g.source}/${i}`,
      game: g.id,
      title: g.title,
      when: backup
        ? ago(backup.createdAt, now)
        : known
          ? copy.row.noBackup
          : s.history.phase === "failed"
            ? copy.row.historyUnknown
            : copy.row.loading,
      hints,
      badge: pending.has(g.id) ? copy.conflict.badge : null,
      canBackup: usable,
      restore: usable && backup ? { op: "restore", snapshot: backup.id } : null,
      undo: usable && undo ? { op: "undo", snapshot: undo.id } : null,
      backupLabel: ui.busy ? copy.row.working : copy.row.backup,
      confirm,
      note: noteText(ui.note),
      noteTone: noteTone(ui.note),
    };
  });
}

const NO_LIST = /no game manifest yet|only custom games are known|manifest not updated/;

function gamesMessage(s: State): PanelView["games"]["message"] {
  const { phase, data, error } = s.library;
  if (data === null) {
    if (s.status.data && s.status.data.engine !== "ok") {
      const t = errorText({ kind: `engine_${s.status.data.engine}`, detail: "" });
      return { title: t.title, body: t.body };
    }
    if (s.status.phase === "failed") return { title: null, body: copy.games.unreachable };
    // The banner has the rest.
    if (phase === "failed" && error) return { title: null, body: errorText(error).title };
    return { title: null, body: phase === "slow" ? copy.games.slow : copy.games.loading };
  }
  if (data.games.length) return null;
  if (phase === "loading" || phase === "slow") {
    return { title: null, body: phase === "slow" ? copy.games.slow : copy.games.loading };
  }
  const has = (re: RegExp) => data.warnings.some((w) => re.test(w));
  const body = has(NO_LIST)
    ? copy.games.emptyNoList
    : has(/offline/)
      ? copy.games.emptyOffline
      : copy.games.emptyNothing;
  return { title: copy.games.empty, body };
}

function automatic(s: State): PanelView["automatic"] {
  const st = s.status.data;
  const button = s.toggling ? copy.status.working : st?.watching ? copy.status.stop : copy.status.start;
  const off = { button, enabled: false, turnOn: !st?.watching };
  if (!st) {
    const text =
      s.status.phase === "failed" ? copy.errors.no_backend.title : s.status.phase === "slow" ? copy.status.slow : copy.status.loading;
    return { ...off, text };
  }
  if (st.engine !== "ok") return { ...off, enabled: st.watching && !s.toggling, text: copy.status.noEngine };
  return {
    button,
    enabled: !s.toggling && s.status.phase !== "failed",
    turnOn: !st.watching,
    text: st.watching ? copy.status.running : copy.status.stopped,
  };
}

function banners(s: State): Banner[] {
  const out: Banner[] = [];
  const st = s.status.data;
  if (s.status.phase === "failed") {
    out.push(errorBanner("status", "error", { kind: "no_backend", detail: "" }));
  }
  const engineBad = st !== null && st.engine !== "ok";
  if (engineBad) out.push(errorBanner("engine", "error", { kind: `engine_${st.engine}`, detail: "" }));
  if (st && !st.watching && st.died) {
    const body = st.died.kind === "locked" ? copy.status.diedLocked : copy.status.diedBody;
    out.push({ key: "died", tone: "error", title: copy.status.died, body, detail: detailOf(st.died) });
  }
  if (s.toggleError) out.push(errorBanner("toggle", "error", s.toggleError));

  const waiting = conflicts(s);
  if (waiting.length) {
    out.push({ key: "conflict", tone: "warning", title: copy.conflict.banner(waiting.length), body: copy.conflict.bannerBody, detail: null });
  }
  const sync = s.sync.data;
  if (sync) {
    const kind =
      sync.backend === "credentials-rejected"
        ? sync.error === "credentials_missing"
          ? "credentials_missing"
          : "credentials_rejected"
        : sync.backend === "quota-exceeded"
          ? "quota_exceeded"
          : sync.error;
    if (kind) out.push(errorBanner("backend", kind === "backend" ? "warning" : "error", { kind, detail: "" }));
    const bad = sync.games.filter((g) => g.state === "error");
    if (bad.length) {
      const t = bad.map((g) => `${g.title}: ${errorText({ kind: g.error ?? "other", detail: "" }).title}`);
      out.push({ key: "sync-games", tone: "warning", title: copy.sync.gameErrors(bad.length), body: t.slice(0, 3).join("; "), detail: null });
    }
    if (sync.skewWarning) out.push({ key: "skew", tone: "warning", title: copy.sync.skew, body: copy.sync.skewBody, detail: null });
  }
  if (s.sync.phase === "failed" && !engineBad && s.status.phase !== "failed") {
    out.push({ key: "sync", tone: "warning", title: copy.sync.failed, body: copy.sync.failedBody, detail: s.sync.error && detailOf(s.sync.error) });
  }

  if (!engineBad) {
    if (s.library.phase === "failed" && s.library.error) {
      const b = errorBanner("library", "error", s.library.error);
      out.push(s.library.data ? { ...b, body: `${b.body} ${copy.games.stale}` } : b);
    }
    if (s.history.phase === "failed" && s.history.error) {
      out.push(errorBanner("history", "warning", s.history.error, copy.games.historyFailed));
    }
  }
  const unreadable = s.history.data?.unreadable ?? 0;
  if (unreadable) {
    out.push({ key: "damaged", tone: "error", title: copy.games.damaged(unreadable), body: copy.games.damagedBody, detail: null });
  }
  const warnings = s.library.data?.games.length ? s.library.data.warnings : [];
  if (warnings.length) {
    out.push({ key: "warnings", tone: "info", title: copy.games.warnings(warnings.length), body: warnings.slice(0, 3).join("; ").slice(0, 300), detail: null });
  }
  return out;
}

export function view(s: State, now: number): PanelView {
  const sync = s.sync.data;
  const waiting = conflicts(s);
  const loading = (p: string) => p === "loading" || p === "slow";
  return {
    badge: waiting.length,
    automatic: automatic(s),
    banners: banners(s),
    sync: sync && {
      text: sync.pending
        ? copy.sync.pending(sync.pending)
        : sync.backend === "waiting"
          ? copy.sync.waiting
          : sync.backend === "ready" && sync.games.length > 0 && sync.games.every((g) => g.state === "in-sync")
            ? copy.sync.inSync
            : "",
      waitingGames: waiting.filter((g) => g.conflict).map((g) => ({ game: g.id, title: g.title })),
    },
    games: {
      title: copy.sections.games(s.library.data?.games.length ?? null),
      message: gamesMessage(s),
      rows: rows(s, now),
      canRefresh: !loading(s.library.phase) || s.status.data?.engine !== "ok",
    },
    review: review(s, now),
  };
}
