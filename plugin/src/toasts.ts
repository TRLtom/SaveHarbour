/** Which moments deserve a toast. Pure, apart from the `seen` set it is given. */

import { copy } from "./copy.js";
import { errorText } from "./view.js";
import type { EngineEvent, Sync } from "./wire.js";

export type Toast = { title: string; body: string };

export function eventToast(e: EngineEvent): Toast | null {
  const game = e.title ?? e.game;
  switch (e.event) {
    case "snapshot_taken":
      return { title: copy.name, body: copy.toast.backedUp(game ?? copy.toast.aGame) };
    case "error":
      return { title: copy.name, body: copy.toast.failed(errorText(e.error).title, game) };
    case "recovered":
      return { title: copy.name, body: copy.toast.recovered(game ?? copy.toast.aGame) };
    default:
      return null;
  }
}

/** Once per conflict, not once per poll. */
export function conflictToasts(sync: Sync, seen: Set<string>): Toast[] {
  const out: Toast[] = [];
  for (const g of sync.games) {
    if (!g.conflict) continue;
    const key = `${g.id}/${g.conflict.local}/${g.conflict.remote}`;
    if (seen.has(key)) continue;
    seen.add(key);
    out.push({ title: g.title, body: copy.conflict.toast });
  }
  return out;
}
