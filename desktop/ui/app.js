import * as f from "./format.js";

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (s) => document.querySelector(s);

let view = null;
let page = "status";
/** Open histories and running operations, by row. */
const open = new Set();
const busy = new Set();

/** Build an element. Text is always text, never markup: titles are not ours. */
function el(tag, props = {}, ...children) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) k in e ? (e[k] = v) : e.setAttribute(k, v);
  if (tag === "button") e.dataset.key = props.name ?? "";
  e.append(...children.filter((c) => c !== null && c !== undefined && c !== false));
  return e;
}

function note(text) {
  $("#note").textContent = text ?? "";
  $("#note").hidden = !text;
}

const explain = (e) => {
  const { text, detail } = f.failure(e);
  return detail && detail !== text ? `${text} (${detail})` : text;
};

/** Run one operation at a time per key; failures become the note. */
async function run(key, op, done) {
  if (busy.has(key)) return;
  busy.add(key);
  note(null);
  render();
  try {
    const r = await op();
    if (done) note(done(r));
  } catch (e) {
    note(explain(e));
  } finally {
    busy.delete(key);
    await load();
  }
}

function ask(title, body, go, needsClosed = false) {
  const d = $("#confirm");
  d.querySelector("h2").textContent = title;
  d.querySelector(".body").replaceChildren(...body);
  const ok = d.querySelector(".go");
  const box = d.querySelector("#closed input");
  d.querySelector("#closed").hidden = !needsClosed;
  box.checked = false;
  ok.textContent = go;
  ok.disabled = needsClosed;
  box.onchange = () => (ok.disabled = !box.checked);
  d.returnValue = "cancel";
  d.showModal();
  return new Promise((r) => d.addEventListener("close", () => r(d.returnValue === "ok"), { once: true }));
}

/** Try; if the engine cannot tell whether the game is closed, ask the user once.
 * A game that is seen running is refused again, whatever they say. */
async function maybeRunning(title, op) {
  try {
    return await op(false);
  } catch (e) {
    if (e?.kind !== "game_running") throw e;
    const go = await ask(title, [el("p", {}, f.ERRORS.game_running)], "Continue", true);
    if (!go) throw e;
    return op(true);
  }
}

// ---- pages ---------------------------------------------------------------

function renderStatus() {
  const v = view;
  const out = [el("h2", {}, "This computer"), el("p", {}, f.watchText(v.watch))];
  const problem = (x) => x && out.push(el("p", { className: "bad" }, explain(x)));
  problem(v.fatal);
  problem(v.store_error);
  problem(v.discovery_error);
  if (v.unreadable) out.push(el("p", { className: "bad" }, `${v.unreadable} backups cannot be read. The others are not affected.`));
  for (const w of v.warnings) out.push(el("p", { className: "dim" }, w));
  out.push(el("h2", {}, "Sync"), el("p", {}, f.syncText(v)));
  const s = v.sync;
  if (s?.next_retry && s.backend === "waiting") out.push(el("p", { className: "dim" }, `Next attempt at ${new Date(s.next_retry).toLocaleTimeString()}.`));
  if (s?.last_error && !f.syncText(v).includes(f.ERRORS[s.last_error])) out.push(el("p", { className: "dim" }, `Last error: ${f.ERRORS[s.last_error] ?? s.last_error}`));
  const skew = f.skewText(s);
  if (skew) out.push(el("p", { className: "warn" }, skew));
  const button = (key, text, op, done) => el("button", { name: key, disabled: busy.has(key) || !!v.fatal, onclick: () => run(key, op, done) }, text);
  out.push(el("div", { className: "actions" },
    button("all", "Snapshot all games", () => invoke("snapshot_all"), f.snapshotAllText),
    v.configured && button("sync", "Sync now", () => invoke("sync_now")),
    v.configured && button("pause", v.paused ? "Resume sync" : "Pause sync", async () => {
      const { desktop } = await invoke("settings");
      await invoke("save_desktop", { desktop: { ...desktop, sync_paused: !v.paused } });
    })));
  out.push(el("h2", {}, "Games"));
  const sync = new Map((s?.games ?? []).map((g) => [g.game, g]));
  for (const g of v.games) {
    const y = sync.get(g.id);
    const pending = y?.pending_uploads ? `, ${y.pending_uploads} pending` : "";
    out.push(el("div", { className: "row" },
      el("span", { className: "grow" }, g.title),
      el("span", {}, g.running ? "Running" : y ? (f.GAME_STATE[y.state] ?? y.state) + pending : `Backed up ${f.ago(g.last_snapshot)}`),
      g.error && el("span", { className: "bad" }, explain(g.error)),
      y?.last_error && el("span", { className: "bad" }, f.ERRORS[y.last_error] ?? y.last_error)));
  }
  if (!v.games.length) out.push(el("p", {}, v.looking ? "Looking for games…" : "No games with saves found."));
  $("#status").replaceChildren(...out);
}

async function restore(g, snap) {
  const key = `restore ${g.id}`;
  await run(key, async () => {
    const at = { game: g.id, source: g.source, snapshot: snap.id };
    const changes = await invoke("preview", at);
    const list = el("ul", {}, ...changes.slice(0, 200).map((c) => el("li", { className: "dim" }, `${c.kind}: ${c.path}`)));
    const go = await ask(`Restore ${g.title}?`, [
      el("p", {}, `Backup from ${new Date(snap.created_at).toLocaleString()}. ${f.changesText(changes)}`),
      list,
      el("p", {}, "The current save is backed up first, so this can be undone."),
    ], "Restore");
    if (!go) return null;
    return maybeRunning(`Restore ${g.title}?`, (idle) => invoke("restore", { ...at, idle }));
  }, (r) => r && `${g.title} restored. To undo, restore the backup marked “${f.TRIGGER["pre-restore"]}”.`);
}

function renderLibrary() {
  const v = view;
  const out = [el("div", { className: "actions" },
    el("button", { name: "scan", disabled: busy.has("scan") || !!v.fatal, onclick: () => run("scan", () => invoke("discover")) }, busy.has("scan") ? "Looking…" : "Look for games"))];
  for (const g of v.games) {
    const id = `${g.id}/${g.source}`;
    const key = `restore ${g.id}`;
    const flags = [g.source ?? "not installed here", g.excluded && "excluded", g.steam_cloud && "Steam Cloud may also sync it", !g.present && g.source && "no saves on this computer"];
    out.push(el("div", { className: "row" },
      el("div", { className: "grow" }, el("div", {}, g.title), el("div", { className: "dim" }, flags.filter(Boolean).join(" · "))),
      el("span", {}, `Last snapshot ${f.ago(g.last_snapshot)}`),
      g.source && !g.excluded && el("button", {
        name: `snap ${id}`,
        disabled: busy.has(`snap ${id}`),
        onclick: () => run(`snap ${id}`, () => maybeRunning(`Back up ${g.title}?`, (idle) => invoke("snapshot", { game: g.id, source: g.source, idle })), (n) => `${g.title}: ${f.n(n, "file")} backed up.`),
      }, "Back up"),
      g.snapshots.length > 0 && el("button", { name: `open ${id}`, "aria-expanded": open.has(id), onclick: () => { open.has(id) ? open.delete(id) : open.add(id); render(); } }, `Backups (${g.snapshots.length})`)));
    if (!open.has(id)) continue;
    for (const s of g.snapshots) {
      out.push(el("div", { className: "row" },
        el("span", { className: "grow dim" }, `${new Date(s.created_at).toLocaleString()} · ${f.TRIGGER[s.trigger] ?? s.trigger} · ${f.n(s.files, "file")}, ${f.size(s.bytes)}`),
        g.source && !g.excluded && el("button", { name: `restore ${s.id}`, disabled: busy.has(key), onclick: () => restore(g, s) }, "Restore…")));
    }
  }
  if (!v.games.length) out.push(el("p", {}, v.looking ? "Looking for games…" : "No games with saves found."));
  $("#library").replaceChildren(...out);
}

function renderConflicts() {
  const games = (view.sync?.games ?? []).filter((g) => g.conflict);
  const out = games.length ? [el("p", {}, "Two devices have new progress. The version you do not choose is kept and can be restored. You can also decide later.")] : [el("p", {}, "No conflicts.")];
  for (const g of games) {
    const c = g.conflict;
    const newest = f.newer(c.sides, view.sync.skew_trusted);
    const card = (choice, name) => {
      const s = c.sides?.[choice];
      const label = newest === choice ? `Use ${name} (newer)` : `Use ${name}`;
      const pick = async () => {
        const go = await ask(`${g.title}: use ${name}?`, [el("p", {}, "The other version is archived and can be restored.")], label);
        if (go) run(`resolve ${g.game}`, () => maybeRunning(`${g.title}: use ${name}?`, (idle) => invoke("resolve", { game: g.game, choice, idle })), () => `${g.title}: choice saved. The other version was kept.`);
      };
      return el("div", { className: "card" },
        el("p", {}, el("strong", {}, s?.device_name || name)),
        el("p", {}, s ? `Last played ${new Date(s.last_played).toLocaleString()}` : "Details are not available."),
        s && el("p", {}, `${f.n(s.files, "file")}, ${f.size(s.bytes)}`),
        s && s.changed_files !== null && el("p", { className: "dim" }, `${s.changed_files} changed since last sync`),
        choice === "remote" && el("p", { className: "dim" }, c.remote_device),
        el("button", { name: `${choice} ${g.game}`, disabled: busy.has(`resolve ${g.game}`), onclick: pick }, label));
    };
    out.push(el("h2", {}, g.title), el("div", { className: "cards" }, card("local", "this computer's"), card("remote", "the other device's")));
  }
  $("#conflicts").replaceChildren(...out);
}

// ---- settings: not redrawn while somebody types ---------------------------

const backend = $("#backend");
const desktop = $("#desktop");
let shown = null;

function backendFields() {
  const kind = backend.kind.value;
  $(".remote").hidden = kind === "local";
  for (const e of backend.querySelectorAll(".s3")) e.hidden = kind !== "s3";
  for (const e of backend.querySelectorAll(".webdav")) e.hidden = kind !== "webdav";
  $("#user-label").textContent = kind === "s3" ? "Access key id" : "User";
  $("#secret-label").textContent = kind === "s3" ? "Secret access key" : "Password";
  $("#plain-http").hidden = !backend.endpoint.value.startsWith("http://");
  const at = { keyring: "Credentials are in the system keyring. Leave both fields empty to keep them.", fallback: "Credentials are in an unencrypted file. Enter them again to move them to the system keyring." };
  $("#stored").textContent = kind === shown?.kind ? at[shown.credentials] ?? "" : "";
}

async function loadSettings() {
  shown = await invoke("settings");
  for (const k of ["kind", "endpoint", "bucket", "prefix", "region", "provider", "vendor"]) backend[k].value = shown[k] ?? "";
  backend.user.value = backend.secret.value = "";
  desktop.auto_snapshot.checked = shown.desktop.auto_snapshot;
  desktop.retention.value = shown.desktop.retention;
  desktop.autostart.checked = shown.autostart === true;
  desktop.autostart.disabled = shown.autostart === null;
  backendFields();
}

backend.addEventListener("input", backendFields);
backend.addEventListener("submit", (e) => {
  e.preventDefault();
  const form = Object.fromEntries(new FormData(backend));
  backend.secret.value = "";
  run("backend", async () => {
    await invoke("save_backend", { form });
    await loadSettings();
  }, () => "Storage saved.");
});
desktop.addEventListener("submit", async (e) => {
  e.preventDefault();
  const next = { auto_snapshot: desktop.auto_snapshot.checked, retention: desktop.retention.value };
  const autostart = desktop.autostart.checked;
  if (next.retention === "free" && shown?.desktop.retention !== "free") {
    const go = await ask("Delete older backups?", [el("p", {}, "Older backups of every game are deleted within a day, and daily from then on, including those you made by hand. The latest per game, recent safety copies and pinned backups stay. Deleting cannot be undone.")], "Delete older backups");
    if (!go) return;
  }
  run("desktop", async () => {
    // Pausing lives in the tray as well: take its current value.
    const now = await invoke("settings");
    await invoke("save_desktop", { desktop: { ...now.desktop, ...next } });
    if (now.autostart !== null && now.autostart !== autostart) await invoke("set_autostart", { on: autostart });
    await loadSettings();
  }, () => "Saved.");
});

// ---- frame -----------------------------------------------------------------

let drawn = "";

/** Redraw only what differs, so that clicks and keyboard focus survive. */
function render() {
  if (!view) return;
  const state = JSON.stringify([view, page, [...open], [...busy], Math.floor(Date.now() / 60000)]);
  if (state === drawn) return;
  drawn = state;
  const section = $(`#${page}`);
  const buttons = () => [...section.querySelectorAll("button")];
  const focused = buttons().find((b) => b === document.activeElement);
  const at = focused && { label: focused.dataset.key, nth: buttons().filter((b) => b.dataset.key === focused.dataset.key).indexOf(focused) };
  draw();
  if (at && page !== "settings") buttons().filter((b) => b.dataset.key === at.label)[at.nth]?.focus();
}

function draw() {
  $("#summary").textContent = view.summary;
  $("#summary").className = view.light;
  for (const b of document.querySelectorAll("nav button")) {
    b.dataset.page === page ? b.setAttribute("aria-current", "page") : b.removeAttribute("aria-current");
    $(`#${b.dataset.page}`).hidden = b.dataset.page !== page;
  }
  const conflicts = (view.sync?.games ?? []).filter((g) => g.conflict).length;
  $("nav [data-page=conflicts]").textContent = conflicts ? `Conflicts (${conflicts})` : "Conflicts";
  if (page === "status") renderStatus();
  if (page === "library") renderLibrary();
  if (page === "conflicts") renderConflicts();
}

async function load() {
  try {
    view = await invoke("view");
  } catch (e) {
    note(explain(e));
  }
  render();
}

for (const b of document.querySelectorAll("nav button")) {
  b.onclick = () => {
    page = b.dataset.page;
    if (page === "settings") loadSettings().catch((e) => note(explain(e)));
    render();
  };
}
await listen("changed", load);
setInterval(render, 60000); // "5 min ago"
load();
