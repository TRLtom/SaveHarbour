import assert from "node:assert/strict";
import { test } from "node:test";
import * as f from "../ui/format.js";

const base = { configured: true, paused: false, syncing: false, sync_blocked: null };
const sync = (o) => ({ ...base, sync: { pending_uploads: 0, backend: "ready", last_error: null, ...o } });

test("the number waiting is always shown", () => {
  assert.equal(f.syncText(sync({})), "Everything is synced.");
  for (const o of [{}, { backend: "waiting", last_error: "backend" }, { backend: "credentials-rejected" }, { backend: "quota-exceeded" }])
    assert.match(f.syncText(sync({ pending_uploads: 4, ...o })), /4 pending/);
  assert.match(f.syncText({ ...sync({ pending_uploads: 4 }), paused: true }), /paused\. 4 pending/);
  assert.match(f.syncText({ ...base, configured: false }), /not set up/);
});

test("missing credentials are not called refused", () => {
  assert.match(f.syncText(sync({ backend: "credentials-rejected", last_error: "credentials_missing" })), /No credentials/);
});

test("failures fall back to the engine's words", () => {
  assert.match(f.failure({ kind: "new_kind", message: "boom" }).text, /boom/);
  assert.ok(f.failure(null).text);
});

test("no side is called newer without a trusted clock", () => {
  const sides = { local: { last_played: "2026-01-02T00:00:00Z" }, remote: { last_played: "2026-01-01T00:00:00Z" } };
  assert.equal(f.newer(sides, true), "local");
  assert.equal(f.newer(sides, false), null);
  assert.equal(f.newer(null, true), null);
});

test("small texts", () => {
  assert.equal(f.size(999), "999 B");
  assert.equal(f.size(1500), "1.5 kB");
  assert.equal(f.ago("2026-01-01T00:00:00Z", Date.parse("2026-01-01T03:00:00Z")), "3 h ago");
  assert.equal(f.ago(null), "never");
  assert.equal(f.changesText([]), "No files would change.");
  assert.equal(f.changesText([{ kind: "add" }, { kind: "remove" }, { kind: "remove" }]), "1 file added, 2 files removed");
  assert.equal(f.skewText({ skew_warning: false }), null);
  assert.match(f.skewText({ skew_warning: true, skew_ms: -600000 }), /10 minutes/);
  assert.match(f.snapshotAllText({ taken: 1, running: ["a"], failed: [["b", {}]] }), /1 game backed up; 1 skipped.*1 failed: b/);
});
