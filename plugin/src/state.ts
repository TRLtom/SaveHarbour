/** The panel's state machine. Pure. */

import type { BackupDone, Failure, History, Library, Outcome, Status, SyncAnswer } from "./wire.js";

/** Something that is loaded, keeping the last good value through failures. */
export type Remote<T> = { phase: "loading" | "slow" | "ready" | "failed"; data: T | null; error: Failure | null };

export type Op = "backup" | "restore" | "undo" | "resolve";
export type Confirm = { op: "restore" | "undo"; snapshot: string };
export type Note = { kind: "backed-up"; done: BackupDone } | { kind: "restored" } | { kind: "resolved" } | { kind: "failed"; error: Failure };

export type GameUi = { busy: Op | null; confirm: Confirm | null; note: Note | null };

export type State = {
  status: Remote<Status>;
  library: Remote<Library>;
  history: Remote<History>;
  sync: Remote<SyncAnswer>;
  toggling: boolean;
  toggleError: Failure | null;
  ui: Record<string, GameUi>;
  /** Game whose conflict is open. Only the user opens one. */
  review: string | null;
};

type Data = { status: Status; library: Library; history: History; sync: SyncAnswer };
export type Source = keyof Data;

type Loaded = { [S in Source]: { type: "loaded"; source: S; result: Outcome<Data[S]> } }[Source];

export type Action =
  | { type: "loading"; source: Source }
  | { type: "slow"; source: Source }
  | Loaded
  | { type: "toggle-started" }
  | { type: "toggle-finished"; error: Failure | null }
  | { type: "ask"; game: string; confirm: Confirm }
  | { type: "cancel"; game: string }
  | { type: "op-started"; game: string; op: Op }
  | { type: "op-finished"; game: string; note: Note }
  | { type: "review"; game: string }
  | { type: "decide-later" };

const empty = { phase: "loading", data: null, error: null } as const;
export const initial: State = {
  status: empty,
  library: empty,
  history: empty,
  sync: empty,
  toggling: false,
  toggleError: null,
  ui: {},
  review: null,
};

export const idle: GameUi = { busy: null, confirm: null, note: null };
export const uiOf = (s: State, game: string): GameUi =>
  Object.prototype.hasOwnProperty.call(s.ui, game) ? s.ui[game] : idle;

const withUi = (s: State, game: string, ui: Partial<GameUi>): State => ({
  ...s,
  ui: { ...s.ui, [game]: { ...uiOf(s, game), ...ui } },
});

export function reduce(s: State, a: Action): State {
  switch (a.type) {
    case "loading":
      return { ...s, [a.source]: { ...s[a.source], phase: "loading" } };
    case "slow":
      if (s[a.source].phase !== "loading") return s;
      return { ...s, [a.source]: { ...s[a.source], phase: "slow" } };
    case "loaded": {
      const before = s[a.source];
      const next = a.result.ok
        ? { phase: "ready", data: a.result.data, error: null }
        : { phase: "failed", data: before.data, error: a.result.error };
      const out = { ...s, [a.source]: next } as State;
      // Settled meanwhile, e.g. on the other device.
      if (a.source === "sync" && out.review !== null) {
        const open = out.sync.data?.games.some((g) => g.id === out.review && g.conflict);
        if (!open) out.review = null;
      }
      return out;
    }
    case "toggle-started":
      return { ...s, toggling: true, toggleError: null };
    case "toggle-finished":
      return { ...s, toggling: false, toggleError: a.error };
    case "ask":
      if (uiOf(s, a.game).busy) return s;
      return withUi(s, a.game, { confirm: a.confirm, note: null });
    case "cancel":
      return withUi(s, a.game, { confirm: null });
    case "op-started":
      return withUi(s, a.game, { busy: a.op, confirm: null, note: null });
    case "op-finished": {
      const out = withUi(s, a.game, { busy: null, note: a.note });
      return a.note.kind === "resolved" && s.review === a.game ? { ...out, review: null } : out;
    }
    case "review":
      return { ...s, review: a.game };
    case "decide-later":
      return { ...s, review: null };
  }
}
