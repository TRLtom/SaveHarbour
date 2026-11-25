/**
 * Talks to the backend and holds the state, for as long as the plugin is loaded:
 * the badge has to be right while the panel is closed. It never hooks into Steam's
 * launch of a game (S6).
 */

import { initial, reduce, uiOf, type Action, type Confirm, type Note, type Source, type State } from "./state.js";
import { conflictToasts, eventToast, type Toast } from "./toasts.js";
import { outcome, readBackup, readEvents, readHistory, readLibrary, readStatus, readSync, type Outcome } from "./wire.js";

type Call<A extends unknown[]> = (...args: A) => Promise<unknown>;
export type Backend = {
  status: Call<[]>;
  scan: Call<[]>;
  all_snapshots: Call<[]>;
  backup: Call<[string]>;
  restore: Call<[string, string]>;
  sync_status: Call<[]>;
  resolve_conflict: Call<[string, string]>;
  start_watch: Call<[]>;
  stop_watch: Call<[]>;
  poll_events: Call<[]>;
};

export type Timing = { poll: number; slow: number; quick: number; long: number };
// The backend gives an engine command 180 s; commands may queue behind each other.
export const TIMING: Timing = { poll: 4000, slow: 8000, quick: 20000, long: 600000 };

/** Never rejects and never hangs. */
async function ask<T>(call: () => Promise<unknown>, ms: number, read: (v: unknown) => Outcome<T>): Promise<Outcome<T>> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const late = new Promise<Outcome<T>>((done) => {
    timer = setTimeout(() => done({ ok: false, error: { kind: "timeout", detail: "" } }), ms);
  });
  try {
    return await Promise.race([call().then(read), late]);
  } catch {
    // The call did not get through; its text is Decky's and of no use here.
    return { ok: false, error: { kind: "no_backend", detail: "" } };
  } finally {
    clearTimeout(timer);
  }
}

export class Store {
  state: State = initial;
  private listeners = new Set<() => void>();
  private timer: ReturnType<typeof setInterval> | undefined;
  private polling = false;
  private loading = new Set<Source>();
  private seen = new Set<string>();

  constructor(
    private backend: Backend,
    private toast: (t: Toast) => void,
    private timing: Timing = TIMING,
  ) {}

  subscribe = (f: () => void) => {
    this.listeners.add(f);
    return () => {
      this.listeners.delete(f);
    };
  };

  private dispatch(a: Action) {
    this.state = reduce(this.state, a);
    this.listeners.forEach((f) => f());
  }

  start() {
    this.stop();
    void this.poll().then(() => this.refresh());
    this.timer = setInterval(() => void this.poll(), this.timing.poll);
  }

  stop() {
    clearInterval(this.timer);
    this.timer = undefined;
  }

  private async load<S extends Source>(source: S, call: () => Promise<unknown>, read: (v: unknown) => Outcome<any>, quiet: boolean) {
    if (this.loading.has(source)) return;
    this.loading.add(source);
    if (!quiet) this.dispatch({ type: "loading", source });
    const slow = setTimeout(() => this.dispatch({ type: "slow", source }), this.timing.slow);
    const long = source === "library" || source === "history";
    const result = await ask(call, long ? this.timing.long : this.timing.quick, read);
    clearTimeout(slow);
    this.loading.delete(source);
    this.dispatch({ type: "loaded", source, result } as Action);
  }

  private loadHistory = () =>
    this.load("history", () => this.backend.all_snapshots(), (v) => outcome(v, readHistory), this.state.history.data !== null);

  /** Look again at everything that does not refresh by itself. */
  refresh = async () => {
    if (this.state.status.data?.engine !== "ok") await this.poll();
    if (this.state.status.data?.engine !== "ok") return;
    await Promise.all([
      this.load("library", () => this.backend.scan(), (v) => outcome(v, readLibrary), false),
      this.loadHistory(),
    ]);
  };

  private async poll() {
    if (this.polling) return;
    this.polling = true;
    try {
      const before = this.state.status;
      const status = (v: unknown): Outcome<any> => ({ ok: true, data: readStatus(v) });
      await this.load("status", () => this.backend.status(), status, true);
      if (this.state.status.phase === "failed") return;
      await this.load("sync", () => this.backend.sync_status(), (v) => outcome(v, readSync), true);
      const synced = this.state.sync.data;
      if (synced) for (const t of conflictToasts(synced, this.seen)) this.toast(t);
      const events = await ask(() => this.backend.poll_events(), this.timing.quick, (v) => ({ ok: true, data: readEvents(v) }));
      if (events.ok && events.data.length) {
        for (const e of events.data) {
          const t = eventToast(e);
          if (t) this.toast(t);
        }
        if (events.data.some((e) => e.event === "snapshot_taken" || e.event === "recovered")) void this.loadHistory();
      }
      // Came back after having been unreachable or missing.
      const back = before.phase === "failed" || (before.data !== null && before.data.engine !== "ok");
      if (back && this.state.status.data?.engine === "ok") void this.refresh();
    } finally {
      this.polling = false;
    }
  }

  toggleWatch = async () => {
    if (this.state.toggling) return;
    const on = !this.state.status.data?.watching;
    this.dispatch({ type: "toggle-started" });
    const r = await ask(
      () => (on ? this.backend.start_watch() : this.backend.stop_watch()),
      this.timing.quick,
      (v) => outcome(v, () => null),
    );
    await this.poll();
    this.dispatch({ type: "toggle-finished", error: r.ok ? null : r.error });
  };

  askConfirm = (game: string, confirm: Confirm) => this.dispatch({ type: "ask", game, confirm });
  cancel = (game: string) => this.dispatch({ type: "cancel", game });
  review = (game: string) => this.dispatch({ type: "review", game });
  decideLater = () => this.dispatch({ type: "decide-later" });

  private async op(game: string, op: "backup" | "restore" | "undo" | "resolve", call: () => Promise<unknown>, done: (data: unknown) => Note) {
    if (uiOf(this.state, game).busy) return;
    this.dispatch({ type: "op-started", game, op });
    const r = await ask(call, this.timing.long, (v) => outcome(v, done));
    const note: Note = r.ok ? r.data : { kind: "failed", error: r.error };
    this.dispatch({ type: "op-finished", game, note });
    await (op === "resolve" ? Promise.all([this.poll(), this.loadHistory()]) : this.loadHistory());
  }

  backup = (game: string) =>
    this.op(game, "backup", () => this.backend.backup(game), (d) => ({ kind: "backed-up", done: readBackup(d) }));
  restore = (game: string, c: Confirm) =>
    this.op(game, c.op, () => this.backend.restore(game, c.snapshot), () => ({ kind: "restored" }));
  resolve = (game: string, choice: "local" | "remote") =>
    this.op(game, "resolve", () => this.backend.resolve_conflict(game, choice), () => ({ kind: "resolved" }));

}
