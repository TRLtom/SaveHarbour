// Renders the bundle that ships, with Decky and React replaced by stand-ins.
// Finds crashes and missing text; says nothing about how it looks.
import assert from "node:assert/strict";
import { test } from "node:test";

const el = (type, props) => ({ type, props: props ?? {} });
class Component {
  constructor(props) {
    this.props = props;
  }
}
globalThis.SP_JSX = { jsx: el, jsxs: el, Fragment: "fragment" };
globalThis.SP_REACT = {
  Component,
  createElement: (type, props, ...children) => el(type, { ...props, children }),
  createContext: () => ({ Provider: "p", Consumer: "c" }),
  useEffect() {},
  useReducer: (_, x) => [x, () => {}],
};
const names = ["DialogButton", "Focusable", "Navigation", "PanelSection", "PanelSectionRow", "ButtonItem"];
globalThis.DFL = { ...Object.fromEntries(names.map((n) => [n, n])), staticClasses: { Title: "t" } };
// The panel only calls this from the support link; no test presses it.
DFL.Navigation = { NavigateToExternalWeb() {} };

let answers = {};
globalThis.window = globalThis;
window.__DECKY_SECRET_INTERNALS_DO_NOT_USE_OR_YOU_WILL_BE_FIRED_deckyLoaderAPIInit = {
  connect: () => ({
    _version: 2,
    callable: (name) => async () => answers[name],
    toaster: { toast() {} },
  }),
};

/** Text and buttons of a tree. */
function render(node, out = []) {
  if (node === null || node === undefined || typeof node === "boolean") return out;
  if (Array.isArray(node)) node.forEach((n) => render(n, out));
  else if (typeof node !== "object") out.push(String(node));
  else {
    assert.ok(node.type, "component is undefined");
    const { type, props } = node;
    // The icon library's own svg is not ours to check.
    if (typeof type === "function" && type.name.startsWith("Fa")) return out;
    if (typeof type === "function") {
      render(type.prototype instanceof Component ? new type(props).render() : type(props), out);
    } else {
      if (props.title) out.push(props.title);
      if (props.label) out.push(props.label);
      if (props.onClick && !props.disabled) out.push({ press: props.onClick });
      render(props.children, out);
    }
  }
  return out;
}

const { default: plugin } = await import("../dist/index.js");
const GAME = { id: "tunic", title: "TUNIC", source: "steam", flags: ["steam-cloud"] };
const conflict = { local: "L", remote: "R", remote_device: "d" };
const full = {
  status: { engine: true, engine_state: "ok", watching: true },
  scan: { ok: true, data: { games: [GAME], warnings: ["w"] } },
  all_snapshots: { ok: true, data: { snapshots: [{ id: "L", game: "tunic", created_at: "2026-11-25T10:00:00Z", trigger: "exit", files: 1, bytes: 5 }] } },
  sync_status: {
    ok: true,
    data: { supported: true, status: { backend: "ready", games: [{ game: "tunic", title: "TUNIC", state: "conflict-pending", conflict }] } },
  },
  poll_events: [],
};

async function panel(a) {
  answers = a;
  const p = plugin();
  render(p.content);
  await new Promise((r) => setTimeout(r, 30));
  return p;
}
const texts = (p) => render(p.content).filter((x) => typeof x === "string").join("\n");

test("every answer missing", async () => {
  const p = await panel({});
  assert.match(texts(p), /Engine not installed/);
  p.onDismount();
});

test("full panel, and review opened by the user", async () => {
  const p = await panel(full);
  assert.match(texts(p), /1 game with two versions/);
  assert.match(texts(p), /TUNIC/);
  assert.match(texts(p), /Support development/);
  render(p.icon);
  const out = render(p.content);
  out[out.indexOf("Review") - 1].press();
  assert.match(texts(p), /Use this device's/);
  assert.match(texts(p), /Decide later/);
  p.onDismount();
});

test("engine missing", async () => {
  const p = await panel({ ...full, status: { engine: false, engine_state: "missing" } });
  assert.match(texts(p), /Engine not installed/);
  p.onDismount();
});
