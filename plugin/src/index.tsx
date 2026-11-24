import {
  ButtonItem,
  PanelSection,
  PanelSectionRow,
  staticClasses,
} from "@decky/ui";
import { callable, definePlugin, toaster } from "@decky/api";
import { useEffect, useState } from "react";
import { FaSave, FaUndo } from "react-icons/fa";

type Result<T> = { ok: true; data: T } | { ok: false; error: string };
type Game = { id: string; title: string; flags?: string[]; files?: unknown[] };
type Snapshot = { id: string; created_at: string; files: number; trigger?: string };

const status = callable<[], { engine: boolean; watching: boolean; last_error?: string }>("status");
const scan = callable<[], Result<{ games: Game[] }>>("scan");
const snapshots = callable<[string], Result<{ snapshots: Snapshot[] }>>("snapshots");
const backup = callable<[string], Result<{ snapshot: string; files: number; bytes: number }>>("backup");
const restore = callable<[string, string], Result<unknown>>("restore");
const startWatch = callable<[], Result<unknown>>("start_watch");
const stopWatch = callable<[], Result<unknown>>("stop_watch");
const pollEvents = callable<[], unknown[]>("poll_events");

function ago(iso: string): string {
  const then = new Date(iso).getTime();
  if (!isFinite(then)) return "unknown";
  const mins = Math.max(0, Math.round((Date.now() - then) / 60000));
  if (mins < 1) return "just now";
  if (mins < 60) return `${mins}m ago`;
  const hours = Math.round(mins / 60);
  if (hours < 24) return `${hours}h ago`;
  return `${Math.round(hours / 24)}d ago`;
}

function GameRow({ game, watching }: { game: Game; watching: boolean }) {
  const [latest, setLatest] = useState<Snapshot | null>(null);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string>("");

  const refresh = async () => {
    const res = await snapshots(game.id);
    if (res.ok) {
      const list = res.data.snapshots;
      setLatest(list.length ? list[list.length - 1] : null);
    }
  };

  useEffect(() => {
    refresh();
  }, [game.id]);

  const onBackup = async () => {
    setBusy(true);
    setNote("");
    const res = await backup(game.id);
    setBusy(false);
    if (res.ok) {
      setNote(`${res.data.files} file(s) backed up`);
      toaster.toast({ title: game.title, body: "Save backed up" });
      refresh();
    } else {
      setNote(res.error);
    }
  };

  const onRestore = async () => {
    if (!latest) return;
    setBusy(true);
    setNote("");
    const res = await restore(game.id, latest.id);
    setBusy(false);
    if (res.ok) {
      setNote("Restored. The previous state was saved first.");
      toaster.toast({ title: game.title, body: "Save restored" });
      refresh();
    } else {
      setNote(res.error);
    }
  };

  const cloud = game.flags?.includes("steam-cloud");

  return (
    <PanelSectionRow>
      <div style={{ display: "flex", flexDirection: "column", gap: "4px", width: "100%" }}>
        <div style={{ display: "flex", justifyContent: "space-between", gap: "8px" }}>
          <span>{game.title}</span>
          <span style={{ opacity: 0.6, fontSize: "0.8em" }}>
            {latest ? ago(latest.created_at) : "no backup yet"}
          </span>
        </div>
        {cloud && (
          <span style={{ opacity: 0.5, fontSize: "0.75em" }}>
            Steam Cloud also syncs this game
          </span>
        )}
        <div style={{ display: "flex", gap: "8px" }}>
          <ButtonItem layout="below" onClick={onBackup} disabled={busy || watching}>
            <FaSave /> {busy ? "Working…" : "Back up"}
          </ButtonItem>
          <ButtonItem layout="below" onClick={onRestore} disabled={busy || watching || !latest}>
            <FaUndo /> Restore
          </ButtonItem>
        </div>
        {note && (
          <span style={{ opacity: 0.7, fontSize: "0.75em", wordBreak: "break-word" }}>{note}</span>
        )}
      </div>
    </PanelSectionRow>
  );
}

function Content() {
  const [state, setState] = useState<{ engine: boolean; watching: boolean }>({
    engine: false,
    watching: false,
  });
  const [games, setGames] = useState<Game[]>([]);
  const [error, setError] = useState<string>("");
  const [busy, setBusy] = useState(false);

  const refresh = async () => {
    const s = await status();
    setState({ engine: s.engine, watching: s.watching });
    const res = await scan();
    if (res.ok) {
      setGames(res.data.games);
      setError("");
    } else {
      setError(res.error);
    }
  };

  useEffect(() => {
    refresh();
    const timer = setInterval(async () => {
      const s = await status();
      setState({ engine: s.engine, watching: s.watching });
      const events = await pollEvents();
      for (const e of events as Array<Record<string, string>>) {
        if (e.event === "snapshot_taken") {
          toaster.toast({ title: "SaveHarbour", body: `Backed up ${e.title ?? e.game}` });
        } else if (e.event === "error") {
          toaster.toast({ title: "SaveHarbour error", body: e.message ?? "unknown" });
        }
      }
    }, 4000);
    return () => clearInterval(timer);
  }, []);

  const toggleWatch = async () => {
    setBusy(true);
    const res = state.watching ? await stopWatch() : await startWatch();
    setBusy(false);
    if (!res.ok) {
      setError(res.error);
    }
    refresh();
  };

  return (
    <>
      <PanelSection title="Automatic backup">
        <PanelSectionRow>
          <ButtonItem layout="below" onClick={toggleWatch} disabled={busy || !state.engine}>
            {state.watching ? "Stop watching for game exits" : "Watch for game exits"}
          </ButtonItem>
        </PanelSectionRow>
        <PanelSectionRow>
          <span style={{ opacity: 0.6, fontSize: "0.8em" }}>
            {!state.engine
              ? "Engine not found next to the plugin."
              : state.watching
                ? "Running. Saves are backed up a few seconds after a game closes."
                : "Stopped. Back up manually below, or turn watching on."}
          </span>
        </PanelSectionRow>
      </PanelSection>

      <PanelSection title={`Games (${games.length})`}>
        {error && (
          <PanelSectionRow>
            <span style={{ color: "#e0a0a0", fontSize: "0.8em" }}>{error}</span>
          </PanelSectionRow>
        )}
        {games.map((g) => (
          <GameRow key={g.id} game={g} watching={state.watching} />
        ))}
        {!games.length && !error && (
          <PanelSectionRow>
            <span style={{ opacity: 0.6, fontSize: "0.8em" }}>No games found yet.</span>
          </PanelSectionRow>
        )}
      </PanelSection>
    </>
  );
}

export default definePlugin(() => {
  return {
    name: "SaveHarbour",
    titleView: <div className={staticClasses.Title}>SaveHarbour</div>,
    content: <Content />,
    icon: <FaSave />,
    onDismount() {},
  };
});
