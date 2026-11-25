// Run with `npm test`, which compiles src/ to .test-build/ first.
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { test } from "node:test";
import { copy } from "../.test-build/copy.js";
import { redact } from "../.test-build/redact.js";
import { initial, reduce, uiOf } from "../.test-build/state.js";
import { Store } from "../.test-build/store.js";
import { ago, errorText, pick, size, view } from "../.test-build/view.js";
import { failure, outcome, readHistory, readLibrary, readStatus, readSync } from "../.test-build/wire.js";

const NOW = Date.parse("2026-11-25T12:00:00Z");
const run = (actions, from = initial) => actions.reduce(reduce, from);
const ok = (source, data) => ({ type: "loaded", source, result: { ok: true, data } });
const bad = (source, kind, detail = "") => ({ type: "loaded", source, result: { ok: false, error: { kind, detail } } });

const status = (o = {}) => ok("status", readStatus({ engine: true, engine_state: "ok", watching: false, ...o }));
const library = (games, warnings = []) => ok("library", readLibrary({ games, warnings }));
const history = (snapshots, unreadable = []) => ok("history", readHistory({ snapshots, unreadable }));
const sync = (s) => ok("sync", readSync({ supported: true, status: { games: [], pending_uploads: 0, backend: "ready", ...s } }));
const TUNIC = { id: "tunic", title: "TUNIC", source: "steam", flags: [] };
const snap = (id, at, o = {}) => ({ id, game: "tunic", created_at: at, trigger: "exit", files: 3, bytes: 40960, ...o });
const CONFLICT = { local: "L", remote: "R", remote_device: "d2" };
const pending = (conflict = CONFLICT) => sync({ games: [{ game: "tunic", title: "TUNIC", state: "conflict-pending", pending_uploads: 0, last_error: null, conflict }] });
const ready = [status(), library([TUNIC]), history([snap("A", "2026-11-25T11:00:00Z")])];
const show = (actions) => view(run(actions), NOW);
const keys = (v) => v.banners.map((b) => b.key);

// --- states of the panel ---

test("before any answer: says what it waits for, nothing can be pressed", () => {
  const v = show([]);
  assert.equal(v.automatic.text, copy.status.loading);
  assert.equal(v.automatic.enabled, false);
  assert.equal(v.games.message.body, copy.games.loading);
  assert.deepEqual(v.banners, []);
  assert.equal(v.review, null);
});

test("slow: the copy changes, and later answers end it", () => {
  const s = run([{ type: "slow", source: "status" }, { type: "slow", source: "library" }]);
  assert.equal(view(s, NOW).automatic.text, copy.status.slow);
  assert.equal(view(s, NOW).games.message.body, copy.games.slow);
  const v = view(run([...ready, { type: "slow", source: "library" }], s), NOW);
  assert.equal(v.games.message, null);
});

test("backend unreachable: error instead of a spinner", () => {
  const v = show([bad("status", "no_backend")]);
  assert.deepEqual(keys(v), ["status"]);
  assert.equal(v.games.message.body, copy.games.unreachable);
  assert.equal(v.automatic.enabled, false);
});

for (const state of ["missing", "not_executable"]) {
  test(`engine ${state}: explained once, buttons off, refresh on`, () => {
    const v = show([status({ engine: false, engine_state: state })]);
    assert.deepEqual(keys(v), ["engine"]);
    assert.equal(v.games.message.title, copy.errors[`engine_${state}`].title);
    assert.equal(v.automatic.enabled, false);
    assert.equal(v.games.canRefresh, true);
  });
}

test("daemon: off, on, died, locked out", () => {
  assert.equal(show(ready).automatic.text, copy.status.stopped);
  const on = show([...ready, status({ watching: true })]);
  assert.equal(on.automatic.text, copy.status.running);
  assert.equal(on.automatic.turnOn, false);
  assert.equal(on.games.rows[0].canBackup, true, "the daemon does not hold the store lock");
  const died = show([...ready, status({ watch_died: { code: 1, kind: "io", message: "disk" } })]);
  assert.equal(died.banners[0].body, copy.status.diedBody);
  assert.equal(died.banners[0].detail, "disk");
  const locked = show([...ready, status({ watch_died: { code: 1, kind: "locked", message: "locked: x" } })]);
  assert.equal(locked.banners[0].body, copy.status.diedLocked);
  const silent = show([...ready, status({ watch_died: { code: -9, kind: null, message: null } })]);
  assert.equal(silent.banners[0].title, copy.status.died);
});

test("turning the daemon on can fail", () => {
  const s = run([...ready, { type: "toggle-started" }]);
  assert.equal(view(s, NOW).automatic.button, copy.status.working);
  assert.equal(view(s, NOW).automatic.enabled, false);
  const v = view(reduce(s, { type: "toggle-finished", error: { kind: "other", detail: "why" } }), NOW);
  assert.equal(v.automatic.enabled, true);
  assert.equal(v.banners[0].detail, "why");
});

for (const [name, warnings, body] of [
  ["nothing has saves", [], copy.games.emptyNothing],
  ["no game list", ["no game manifest yet; only custom games are known (run `scan` online)"], copy.games.emptyNoList],
  ["list not downloaded", ["manifest not updated: dns"], copy.games.emptyNoList],
  ["library offline", ["/run/media/deck/SD: Steam library is offline"], copy.games.emptyOffline],
]) {
  test(`empty library, ${name}: says why`, () => {
    const v = show([status(), library([], warnings), history([])]);
    assert.deepEqual(v.games.message, { title: copy.games.empty, body });
  });
}

test("scan fails: error, and a list that was there stays, marked stale", () => {
  const first = show([status(), bad("library", "other", "boom")]);
  assert.equal(first.banners[0].detail, "boom");
  assert.ok(first.games.message);
  const later = show([...ready, bad("library", "timeout")]);
  assert.equal(later.games.rows.length, 1);
  assert.match(later.banners[0].body, new RegExp(copy.games.stale));
});

test("history: loading, failed and empty are told apart", () => {
  const when = (...a) => show([status(), library([TUNIC]), ...a]).games.rows[0];
  assert.equal(when().when, copy.row.loading);
  assert.equal(when(bad("history", "locked")).when, copy.row.historyUnknown);
  assert.equal(when(history([])).when, copy.row.noBackup);
  assert.equal(when(history([])).restore, null);
  assert.equal(when(history([])).canBackup, true);
  assert.ok(keys(show([...ready, history([], [{ path: "x" }])])).includes("damaged"));
});

test("rows: excluded, unavailable, Steam Cloud, registry", () => {
  const row = (g) => show([status(), library([{ ...TUNIC, ...g }]), history([])]).games.rows[0];
  assert.equal(row({ flags: ["excluded"] }).canBackup, false);
  assert.equal(row({ error: "offline: /x" }).canBackup, false);
  assert.deepEqual(row({ flags: ["steam-cloud"] }).hints, [copy.row.steamCloud]);
  assert.equal(row({ flags: ["registry-unsupported", "new-flag"] }).hints.length, 1);
});

// --- backing up and restoring ---

test("restore takes the newest ordinary backup; the safety copy is the undo", () => {
  const A = snap("A", "2026-11-25T10:00:00Z");
  const P = snap("P", "2026-11-25T11:00:00Z", { trigger: "pre-restore" });
  const C = snap("C", "2026-11-25T11:30:00Z", { trigger: "conflict-loser" });
  const read = (l) => readHistory({ snapshots: l }).snapshots;
  assert.equal(pick(read([P, C, A])).backup.id, "A");
  assert.equal(pick(read([P, A])).undo.id, "P");
  const B = snap("B", "2026-11-25T11:45:00Z");
  assert.equal(pick(read([A, P, B])).undo, null);
  assert.deepEqual(pick([]), { backup: null, undo: null });
  assert.equal(pick(read([snap("X", "nonsense"), A])).backup.id, "A");
});

test("a restore is confirmed first, then runs, then reports", () => {
  const confirm = { op: "restore", snapshot: "A" };
  let s = run([...ready, { type: "ask", game: "tunic", confirm }]);
  assert.match(view(s, NOW).games.rows[0].confirm.text, /1 h ago/);
  assert.equal(uiOf(reduce(s, { type: "cancel", game: "tunic" }), "tunic").confirm, null);
  s = reduce(s, { type: "op-started", game: "tunic", op: "restore" });
  assert.equal(view(s, NOW).games.rows[0].canBackup, false);
  assert.equal(view(s, NOW).games.rows[0].confirm, null);
  assert.equal(reduce(s, { type: "ask", game: "tunic", confirm }), s);
  s = reduce(s, { type: "op-finished", game: "tunic", note: { kind: "restored" } });
  assert.equal(view(s, NOW).games.rows[0].note, copy.row.restored);
});

test("a confirmation for a backup that is gone disappears", () => {
  const v = show([...ready, { type: "ask", game: "tunic", confirm: { op: "restore", snapshot: "gone" } }]);
  assert.equal(v.games.rows[0].confirm, null);
});

test("a failed operation frees the row and says why", () => {
  const note = { kind: "failed", error: { kind: "game_running", detail: "raw" } };
  const row = show([...ready, { type: "op-started", game: "tunic", op: "backup" }, { type: "op-finished", game: "tunic", note }]).games.rows[0];
  assert.equal(row.canBackup, true);
  assert.equal(row.noteTone, "error");
  assert.ok(row.note.includes(copy.errors.game_running.title) && !row.note.includes("raw"));
});

test("files that were skipped are mentioned", () => {
  const note = { kind: "backed-up", done: { files: 1, skipped: 2 } };
  assert.equal(show([...ready, { type: "op-finished", game: "tunic", note }]).games.rows[0].note, "1 file backed up. 2 files could not be included.");
});

// --- sync ---

test("an engine without sync shows no sync section", () => {
  const v = show([...ready, ok("sync", readSync({ supported: false, status: null }))]);
  assert.equal(v.sync, null);
  assert.deepEqual(v.banners, []);
});

for (const [backend, error, title] of [
  ["credentials-rejected", "credentials_rejected", copy.errors.credentials_rejected.title],
  ["credentials-rejected", "credentials_missing", copy.errors.credentials_missing.title],
  ["quota-exceeded", null, copy.errors.quota_exceeded.title],
  ["waiting", "backend", copy.errors.backend.title],
  ["waiting", "backend_unavailable", copy.errors.backend_unavailable.title],
  ["a-new-state", "a_new_kind", copy.errors.other.title],
]) {
  test(`backend ${backend} / ${error}: banner, local backups stay usable`, () => {
    const v = show([...ready, sync({ backend, last_error: error })]);
    assert.equal(v.banners[0].title, title);
    assert.equal(v.games.rows[0].canBackup, true);
  });
}

test("sync: pending, in sync, skew, game errors, status failed", () => {
  const game = (state, last_error = null) => [{ game: "tunic", title: "TUNIC", state, last_error, conflict: null }];
  assert.equal(show([...ready, sync({ pending_uploads: 2 })]).sync.text, copy.sync.pending(2));
  assert.equal(show([...ready, sync({ games: game("in-sync") })]).sync.text, copy.sync.inSync);
  assert.equal(show([...ready, sync({})]).sync.text, "", "nothing known is not 'all synced'");
  assert.deepEqual(keys(show([...ready, sync({ skew_warning: true })])), ["skew"]);
  assert.deepEqual(keys(show([...ready, sync({ games: game("error", "integrity") })])), ["sync-games"]);
  assert.deepEqual(keys(show([...ready, bad("sync", "other")])), ["sync"]);
});

// --- conflicts ---

test("S6: a conflict shows a badge and never opens by itself", () => {
  const v = show([...ready, pending()]);
  assert.equal(v.badge, 1);
  assert.equal(v.review, null);
  assert.deepEqual(keys(v), ["conflict"]);
  assert.equal(v.games.rows[0].badge, copy.conflict.badge);
  assert.equal(v.games.rows[0].canBackup, true);
  assert.deepEqual(v.sync.waitingGames, [{ game: "tunic", title: "TUNIC" }]);
});

test("S6: nothing in the panel reaches into launching games, and nothing logs", () => {
  const dir = new URL("../src/", import.meta.url);
  for (const f of readdirSync(dir)) {
    const text = readFileSync(new URL(f, dir), "utf8");
    assert.doesNotMatch(text, /SteamClient|RegisterForAppLifetime|showModal|console\./, f);
  }
});

const open = [...ready, { type: "review", game: "tunic" }];
const SIDES = {
  local: { device_name: "Deck", last_played: "2026-11-25T10:00:00Z", files: 3, bytes: 40960, changed_files: 1 },
  remote: { device_name: "Desktop", last_played: "2026-11-25T11:00:00Z", files: 4, bytes: 2500000, changed_files: 2 },
};

test("review: full details", () => {
  const r = show([...open.slice(0, 3), pending({ ...CONFLICT, sides: SIDES }), open[3]]).review;
  assert.deepEqual(r.cards[1], {
    choice: "remote",
    device: "Desktop",
    lines: [
      { label: copy.conflict.lastPlayed, value: "1 h ago" },
      { label: copy.conflict.contents, value: "4 files, 2.5 MB" },
      { label: copy.conflict.changed, value: "2 files" },
    ],
    button: "Use Desktop's (newer)",
    preferred: true,
  });
  assert.equal(r.cards[0].button, "Use Deck's");
  assert.equal(r.missing, null);
  assert.equal(r.disabled, false);
});

test("review: from the local history only, no side is called newer", () => {
  const h = history([snap("L", "2026-11-25T10:00:00Z"), snap("R", "2026-11-25T11:00:00Z")]);
  const r = show([...ready, h, pending(), { type: "review", game: "tunic" }]).review;
  assert.deepEqual(r.cards[1].lines, [
    { label: copy.conflict.lastPlayedRaw, value: "1 h ago" },
    { label: copy.conflict.contents, value: "3 files, 41.0 kB" },
    { label: copy.conflict.changed, value: copy.unknown },
  ]);
  assert.deepEqual(r.cards.map((c) => c.preferred), [false, false]);
  assert.equal(r.cards[0].button, "Use this device's");
});

test("review: nothing known", () => {
  const r = show([...ready, pending({}), { type: "review", game: "tunic" }]).review;
  assert.equal(r.missing, copy.conflict.missing);
});

test("review: decide later, working, failed, unsupported, settled elsewhere", () => {
  const s = run([...ready, pending(), { type: "review", game: "tunic" }]);
  const later = reduce(s, { type: "decide-later" });
  assert.equal(view(later, NOW).review, null);
  assert.equal(view(later, NOW).badge, 1);
  const busy = reduce(s, { type: "op-started", game: "tunic", op: "resolve" });
  assert.equal(view(busy, NOW).review.disabled, true);
  const fail = (kind) => view(reduce(busy, { type: "op-finished", game: "tunic", note: { kind: "failed", error: { kind, detail: "" } } }), NOW).review;
  assert.equal(fail("game_running").disabled, false);
  assert.equal(fail("game_running").noteTone, "error");
  assert.equal(fail("unsupported").blocked, copy.conflict.unsupported);
  assert.equal(fail("unsupported").disabled, true);
  assert.equal(reduce(busy, { type: "op-finished", game: "tunic", note: { kind: "resolved" } }).review, null);
  assert.equal(reduce(s, sync({})).review, null);
  assert.equal(reduce(s, bad("sync", "timeout")).review, "tunic", "a hiccup does not close it");
});

// --- reading what the backend sends ---

test("error kinds from what the engine really prints", () => {
  const kind = (error, code = 1) => failure({ ok: false, error, code }).kind;
  assert.equal(kind("close the game; if it is closed, pass --assume-not-running: tunic: game is running or its state is unknown; nothing was written", 10), "game_running");
  assert.equal(kind("locked: another SaveHarbour process is running"), "locked");
  assert.equal(kind('not found: game "x". no game manifest yet', 2), "not_found");
  assert.equal(kind("invalid: several matches, choose with --source: a", 2), "several");
  assert.equal(kind("invalid: x is excluded; use `override include x`", 2), "excluded");
  assert.equal(kind("refusing to run as root"), "root");
  assert.equal(kind("whatever", 40), "disk_space");
  assert.equal(kind("whatever"), "other");
  assert.equal(failure({ kind: "constructor" }).kind, "constructor");
  assert.equal(errorText({ kind: "constructor", detail: "" }), copy.errors.other);
});

test("nonsense from the backend never throws", () => {
  for (const v of [null, undefined, 7, "x", [], {}, { games: 3 }, { games: [null, {}, { id: 4 }] }, { ok: true }, { snapshots: [{ id: "a" }] }]) {
    const s = run([
      ok("status", readStatus(v)),
      ok("library", readLibrary(v)),
      ok("history", readHistory(v)),
      ok("sync", readSync(v)),
      ok("sync", readSync({ supported: true, status: v })),
      { type: "review", game: "constructor" },
    ]);
    assert.ok(view(s, NOW));
    assert.equal(outcome(v, readLibrary).ok, typeof v === "object" && v !== null && v.ok === true);
  }
});

test("secrets are redacted", () => {
  for (const text of [
    "https://tom:hunter2@cloud.example/dav",
    "password = hunter2",
    '{"secret_access_key":"hunter2"}',
    "RCLONE_CONFIG_X_PASS_TOKEN=hunter2 next",
    "Authorization: Bearer hunter2hunter2",
  ]) {
    assert.doesNotMatch(redact(text), /hunter2/, text);
    assert.equal(redact(redact(text)), redact(text));
  }
  assert.equal(redact("credentials rejected: 401"), "credentials rejected: 401");
  assert.equal(failure({ error: "password=hunter2" }).detail, "password=[redacted]");
});

test("times and sizes", () => {
  assert.equal(ago("2026-11-25T11:59:40Z", NOW), copy.ago.now);
  assert.equal(ago("2026-11-25T13:00:00Z", NOW), copy.ago.now);
  assert.equal(ago("2026-11-23T12:00:00Z", NOW), "2 days ago");
  assert.equal(ago(null, NOW), copy.ago.unknown);
  assert.equal(size(0), "0 B");
  assert.equal(size(999_999), "1.0 MB");
});

// --- the store ---

const TIMING = { poll: 1e9, slow: 5, quick: 30, long: 60 };
function fake(o = {}) {
  const calls = [];
  const answers = {
    status: { engine: true, engine_state: "ok", watching: false },
    scan: { ok: true, data: { games: [TUNIC], warnings: [] } },
    all_snapshots: { ok: true, data: { snapshots: [snap("A", "2026-11-25T11:00:00Z")] } },
    sync_status: { ok: true, data: { supported: false } },
    poll_events: [],
    backup: { ok: true, data: { files: 3 } },
    restore: { ok: true, data: {} },
    resolve_conflict: { ok: false, error: "no", kind: "unsupported" },
    start_watch: { ok: true },
    stop_watch: { ok: true },
    ...o,
  };
  const backend = {};
  for (const name of Object.keys(answers)) {
    backend[name] = async (...args) => {
      calls.push([name, ...args]);
      const a = answers[name];
      return typeof a === "function" ? a() : a;
    };
  }
  return { backend, calls, answers };
}
async function started(o) {
  const f = fake(o);
  const toasts = [];
  const store = new Store(f.backend, (t) => toasts.push(t), TIMING);
  store.start();
  await new Promise((r) => setTimeout(r, 150));
  store.stop();
  return { ...f, store, toasts };
}

test("store: loads everything", async () => {
  const { store } = await started();
  assert.equal(view(store.state, NOW).games.rows[0].when, "1 h ago");
});

test("store: hanging and throwing backends end in an error", async () => {
  const hang = await started({ scan: () => new Promise(() => {}) });
  assert.equal(hang.store.state.library.error.kind, "timeout");
  const thrown = await started({ status: () => Promise.reject(new Error("password=x")) });
  assert.equal(thrown.store.state.status.error.kind, "no_backend");
  assert.ok(!thrown.calls.some(([n]) => n === "scan"));
});

test("store: no engine, then installed: loads by itself", async () => {
  const f = await started({ status: { engine: false, engine_state: "missing" } });
  assert.ok(!f.calls.some(([n]) => n === "scan"));
  f.answers.status = { engine: true, engine_state: "ok" };
  f.store.start();
  await new Promise((r) => setTimeout(r, 50));
  f.store.stop();
  assert.equal(f.store.state.library.phase, "ready");
});

test("store: one toast per conflict, none of them modal", async () => {
  const status = { games: [{ game: "tunic", title: "TUNIC", state: "conflict-pending", conflict: CONFLICT }] };
  const f = await started({ sync_status: { ok: true, data: { supported: true, status } } });
  f.store.start();
  await new Promise((r) => setTimeout(r, 50));
  f.store.stop();
  assert.deepEqual(f.toasts, [{ title: "TUNIC", body: copy.conflict.toast }]);
  assert.equal(f.store.state.review, null);
});

test("store: engine messages do not reach toasts", async () => {
  const f = await started({ poll_events: [{ event: "error", kind: "x", message: "password=hunter2", title: null }, { event: "new" }, 5] });
  assert.ok(f.toasts.length > 0 && !JSON.stringify(f.toasts).includes("hunter2"));
});

test("store: a second press while busy does nothing", async () => {
  const f = await started();
  await Promise.all([f.store.backup("tunic"), f.store.backup("tunic")]);
  assert.equal(f.calls.filter(([n]) => n === "backup").length, 1);
});
