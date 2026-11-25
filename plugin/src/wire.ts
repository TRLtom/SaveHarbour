/**
 * What the backend sends, read defensively: fields may be missing, of another
 * type, or have values this version does not know.
 */

import { redact } from "./redact.js";

type Obj = Record<string, unknown>;

export type Failure = { kind: string; detail: string };
export type Outcome<T> = { ok: true; data: T } | { ok: false; error: Failure };

export type EngineState = "ok" | "missing" | "not_executable";
export type Status = { engine: EngineState; watching: boolean; died: Failure | null };
export type Game = { id: string; title: string; source: string; flags: string[]; error: string | null };
export type Library = { games: Game[]; warnings: string[] };
export type Snapshot = {
  id: string;
  game: string;
  createdAt: string | null;
  trigger: string | null;
  files: number | null;
  bytes: number | null;
};
export type History = { snapshots: Snapshot[]; unreadable: number };

/** One version in a conflict. Everything may be unknown. */
export type Side = {
  device: string | null;
  /** Corrected for the device's clock. */
  lastPlayed: string | null;
  files: number | null;
  bytes: number | null;
  changed: number | null;
};
export type Conflict = { local: string; remote: string; remoteDevice: string; sides: { local: Side; remote: Side } };
export type SyncGame = { id: string; title: string; state: string; pending: number; error: string | null; conflict: Conflict | null };
export type Sync = { games: SyncGame[]; pending: number; backend: string; error: string | null; skewWarning: boolean };
/** `null`: this engine has no sync. */
export type SyncAnswer = Sync | null;

const obj = (v: unknown): Obj => (typeof v === "object" && v !== null && !Array.isArray(v) ? (v as Obj) : {});
const arr = (v: unknown): unknown[] => (Array.isArray(v) ? v : []);
const str = (v: unknown): string | null => (typeof v === "string" && v !== "" ? v : null);
const num = (v: unknown): number | null => (typeof v === "number" && isFinite(v) && v >= 0 ? v : null);
const strs = (v: unknown): string[] => arr(v).filter((s): s is string => typeof s === "string");

const BY_CODE: Record<number, string> = { 10: "game_running", 30: "integrity", 40: "disk_space" };

/** The engine's messages start with their kind; context may come before it. */
const BY_TEXT: Array<[RegExp, string]> = [
  [/interrupted restore still has to be recovered/, "recovery_pending"],
  [/game is running or its state is unknown/, "game_running"],
  [/several matches/, "several"],
  [/is excluded/, "excluded"],
  [/\blocked: /, "locked"],
  [/\bcredentials rejected: /, "credentials_rejected"],
  [/\bcredentials missing: /, "credentials_missing"],
  [/\bstorage quota exceeded: /, "quota_exceeded"],
  [/\bstorage backend unavailable: /, "backend_unavailable"],
  [/\bstorage backend: /, "backend"],
  [/\boffline: /, "offline"],
  [/\bintegrity: /, "integrity"],
  [/not enough space on /, "disk_space"],
  [/refusing to run as root/, "root"],
  [/cannot preserve ownership/, "ownership"],
  [/changed during the operation/, "changed"],
  [/\bnot found: /, "not_found"],
  [/\bcannot parse /, "parse"],
];

export function failure(v: unknown): Failure {
  const o = obj(v);
  const detail = redact(str(o.error) ?? str(o.message) ?? "");
  const code = num(o.code);
  const kind =
    str(o.kind) ??
    BY_TEXT.find(([re]) => re.test(detail))?.[1] ??
    (code === null ? undefined : BY_CODE[code]) ??
    "other";
  return { kind, detail };
}

/** Unwrap `{ok, data}`; anything else is a failure. */
export function outcome<T>(v: unknown, read: (data: unknown) => T): Outcome<T> {
  const o = obj(v);
  if (o.ok !== true) return { ok: false, error: failure(v) };
  return { ok: true, data: read(o.data) };
}

export function readStatus(v: unknown): Status {
  const o = obj(v);
  const s = o.engine_state;
  const engine = s === "missing" || s === "not_executable" ? s : o.engine === true ? "ok" : "missing";
  return {
    engine,
    watching: o.watching === true,
    died: o.watch_died == null ? null : failure(o.watch_died),
  };
}

export function readLibrary(v: unknown): Library {
  const o = obj(v);
  const games: Game[] = [];
  for (const g of arr(o.games).map(obj)) {
    const id = str(g.id);
    if (!id) continue;
    const error = str(g.error);
    games.push({
      id,
      title: str(g.title) ?? id,
      source: str(g.source) ?? "",
      flags: strs(g.flags),
      error: error && redact(error),
    });
  }
  return { games, warnings: strs(o.warnings).map(redact) };
}

export function readHistory(v: unknown): History {
  const o = obj(v);
  const snapshots: Snapshot[] = [];
  for (const s of arr(o.snapshots).map(obj)) {
    const id = str(s.id);
    const game = str(s.game);
    if (!id || !game) continue;
    snapshots.push({
      id,
      game,
      createdAt: str(s.created_at),
      trigger: str(s.trigger),
      files: num(s.files),
      bytes: num(s.bytes),
    });
  }
  return { snapshots, unreadable: arr(o.unreadable).length };
}

function readSide(v: unknown): Side {
  const o = obj(v);
  return {
    device: str(o.device_name),
    lastPlayed: str(o.last_played),
    files: num(o.files),
    bytes: num(o.bytes),
    changed: num(o.changed_files),
  };
}

function readConflict(v: unknown): Conflict | null {
  if (v == null) return null;
  const o = obj(v);
  const sides = obj(o.sides);
  return {
    local: str(o.local) ?? "",
    remote: str(o.remote) ?? "",
    remoteDevice: str(o.remote_device) ?? "",
    sides: { local: readSide(sides.local), remote: readSide(sides.remote) },
  };
}

/** The engine's `SyncStatus`, plus the optional `conflict.sides` (README). */
export function readSync(v: unknown): SyncAnswer {
  const o = obj(v);
  if (o.supported !== true) return null;
  const s = obj(o.status);
  const games: SyncGame[] = [];
  for (const g of arr(s.games).map(obj)) {
    const id = str(g.game);
    if (!id) continue;
    games.push({
      id,
      title: str(g.title) ?? id,
      state: str(g.state) ?? "unknown",
      pending: num(g.pending_uploads) ?? 0,
      error: str(g.last_error),
      conflict: readConflict(g.conflict),
    });
  }
  return {
    games,
    pending: num(s.pending_uploads) ?? 0,
    backend: str(s.backend) ?? "unknown",
    error: str(s.last_error),
    skewWarning: s.skew_warning === true,
  };
}

export type BackupDone = { files: number | null; skipped: number };
export function readBackup(v: unknown): BackupDone {
  const o = obj(v);
  return { files: num(o.files), skipped: arr(o.skipped).length };
}

export type EngineEvent = { event: string; game: string | null; title: string | null; error: Failure };
export function readEvents(v: unknown): EngineEvent[] {
  return arr(v).map(obj).flatMap((e) => {
    const event = str(e.event);
    if (!event) return [];
    return [{ event, game: str(e.game), title: str(e.title), error: failure(e) }];
  });
}
