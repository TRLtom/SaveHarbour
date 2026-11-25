import { DialogButton, Focusable, Navigation, PanelSection, PanelSectionRow, ButtonItem, staticClasses } from "@decky/ui";
import { callable, definePlugin, toaster } from "@decky/api";
import { Component, useEffect, useReducer, type CSSProperties, type ReactNode } from "react";
import { FaSave } from "react-icons/fa";

import { copy } from "./copy.js";
import { Store, type Backend } from "./store.js";
import { view, type Banner, type PanelView, type ReviewView, type RowView, type Tone } from "./view.js";

const backend: Backend = {
  status: callable("status"),
  scan: callable("scan"),
  all_snapshots: callable("all_snapshots"),
  backup: callable("backup"),
  restore: callable("restore"),
  sync_status: callable("sync_status"),
  resolve_conflict: callable("resolve_conflict"),
  start_watch: callable("start_watch"),
  stop_watch: callable("stop_watch"),
  poll_events: callable("poll_events"),
};

function usePanel(store: Store): PanelView {
  const [, render] = useReducer((x: number) => x + 1, 0);
  useEffect(() => store.subscribe(render), [store]);
  return view(store.state, Date.now());
}

const COLOURS: Record<Tone, string> = { info: "#8fb8de", warning: "#e0b060", error: "#e08080" };
const small: CSSProperties = { opacity: 0.75, fontSize: "0.8em", overflowWrap: "anywhere" };
const buttons: CSSProperties = { display: "flex", gap: "8px" };
const button: CSSProperties = { minWidth: 0, flex: 1, padding: "8px 4px", fontSize: "0.85em" };
const column: CSSProperties = { display: "flex", flexDirection: "column", gap: "6px", width: "100%" };

function Text({ children, tone }: { children: ReactNode; tone?: Tone }) {
  return <div style={tone && tone !== "info" ? { ...small, opacity: 1, color: COLOURS[tone] } : small}>{children}</div>;
}

function BannerRow({ banner }: { banner: Banner }) {
  return (
    <PanelSectionRow>
      <div style={{ ...column, gap: "2px", borderLeft: `3px solid ${COLOURS[banner.tone]}`, paddingLeft: "8px", boxSizing: "border-box" }}>
        <div>{banner.title}</div>
        <Text>{banner.body}</Text>
        {banner.detail && <Text>{banner.detail}</Text>}
      </div>
    </PanelSectionRow>
  );
}

function Row({ row, store }: { row: RowView; store: Store }) {
  const confirm = row.confirm;
  return (
    <PanelSectionRow>
      <div style={column}>
        <div style={{ display: "flex", justifyContent: "space-between", gap: "8px" }}>
          <span style={{ overflowWrap: "anywhere" }}>{row.title}</span>
          <span style={{ ...small, flexShrink: 0 }}>{row.when}</span>
        </div>
        {row.badge && <Text tone="warning">● {row.badge}</Text>}
        {row.hints.map((h) => (
          <Text key={h}>{h}</Text>
        ))}
        {confirm ? (
          <>
            <Text>{confirm.text}</Text>
            <Focusable style={buttons} flow-children="horizontal">
              <DialogButton style={button} onClick={() => void store.restore(row.game, confirm.action)}>
                {copy.row.confirmRestore}
              </DialogButton>
              <DialogButton style={button} onClick={() => store.cancel(row.game)}>
                {copy.row.cancel}
              </DialogButton>
            </Focusable>
          </>
        ) : (
          <Focusable style={buttons} flow-children="horizontal">
            <DialogButton style={button} disabled={!row.canBackup} onClick={() => void store.backup(row.game)}>
              {row.backupLabel}
            </DialogButton>
            <DialogButton
              style={button}
              disabled={!row.restore}
              onClick={() => row.restore && store.askConfirm(row.game, row.restore)}
            >
              {copy.row.restore}
            </DialogButton>
            {row.undo && (
              <DialogButton style={button} onClick={() => row.undo && store.askConfirm(row.game, row.undo)}>
                {copy.row.undo}
              </DialogButton>
            )}
          </Focusable>
        )}
        {row.note && <Text tone={row.noteTone}>{row.note}</Text>}
      </div>
    </PanelSectionRow>
  );
}

function Review({ review, store }: { review: ReviewView; store: Store }) {
  return (
    <PanelSection title={review.title}>
      <PanelSectionRow>
        <Text>{review.intro}</Text>
      </PanelSectionRow>
      {review.missing && (
        <PanelSectionRow>
          <Text tone="warning">{review.missing}</Text>
        </PanelSectionRow>
      )}
      <PanelSectionRow>
        <Focusable style={{ ...buttons, alignItems: "stretch" }} flow-children="horizontal">
          {review.cards.map((c) => (
            <div
              key={c.choice}
              style={{ ...column, flex: 1, minWidth: 0, padding: "8px", boxSizing: "border-box", background: "rgba(255,255,255,0.06)", borderRadius: "4px" }}
            >
              <div style={{ overflowWrap: "anywhere" }}>{c.device}</div>
              {c.lines.map((l) => (
                <div key={l.label}>
                  <Text>{l.label}</Text>
                  <div style={{ fontSize: "0.85em" }}>{l.value}</div>
                </div>
              ))}
              <DialogButton
                style={{ ...button, flex: "none", marginTop: "auto" }}
                disabled={review.disabled}
                {...(c.preferred ? { autoFocus: true } : {})}
                onClick={() => void store.resolve(review.game, c.choice)}
              >
                {c.button}
              </DialogButton>
            </div>
          ))}
        </Focusable>
      </PanelSectionRow>
      {review.blocked && (
        <PanelSectionRow>
          <Text tone="warning">{review.blocked}</Text>
        </PanelSectionRow>
      )}
      {review.note && (
        <PanelSectionRow>
          <Text tone={review.noteTone}>{review.note}</Text>
        </PanelSectionRow>
      )}
      <PanelSectionRow>
        <ButtonItem layout="below" onClick={store.decideLater}>
          {copy.conflict.later}
        </ButtonItem>
      </PanelSectionRow>
    </PanelSection>
  );
}

function Panel({ store }: { store: Store }) {
  const v = usePanel(store);
  if (v.review) return <Review review={v.review} store={store} />;
  return (
    <>
      {v.banners.length > 0 && (
        <PanelSection>
          {v.banners.map((b) => (
            <BannerRow key={b.key} banner={b} />
          ))}
        </PanelSection>
      )}
      {v.sync && (v.sync.text || v.sync.waitingGames.length > 0) && (
        <PanelSection title={copy.sections.sync}>
          {v.sync.text && (
            <PanelSectionRow>
              <Text>{v.sync.text}</Text>
            </PanelSectionRow>
          )}
          {v.sync.waitingGames.map((g) => (
            <PanelSectionRow key={g.game}>
              <ButtonItem layout="below" label={g.title} onClick={() => store.review(g.game)}>
                {copy.conflict.review}
              </ButtonItem>
            </PanelSectionRow>
          ))}
        </PanelSection>
      )}
      <PanelSection title={copy.sections.automatic}>
        <PanelSectionRow>
          <ButtonItem layout="below" disabled={!v.automatic.enabled} onClick={() => void store.toggleWatch()}>
            {v.automatic.button}
          </ButtonItem>
        </PanelSectionRow>
        <PanelSectionRow>
          <Text>{v.automatic.text}</Text>
        </PanelSectionRow>
      </PanelSection>
      <PanelSection title={v.games.title}>
        {v.games.message && (
          <PanelSectionRow>
            <div style={column}>
              {v.games.message.title && <div>{v.games.message.title}</div>}
              <Text>{v.games.message.body}</Text>
            </div>
          </PanelSectionRow>
        )}
        {v.games.rows.map((r) => (
          <Row key={r.key} row={r} store={store} />
        ))}
        <PanelSectionRow>
          <ButtonItem layout="below" disabled={!v.games.canRefresh} onClick={() => void store.refresh()}>
            {copy.refresh}
          </ButtonItem>
        </PanelSectionRow>
      </PanelSection>
      {/* One quiet link, last. It never blocks, delays or nags. */}
      <PanelSection title={copy.support.title}>
        <PanelSectionRow>
          <a
            href={copy.support.url}
            style={{ ...small, color: COLOURS.info, textDecoration: "underline" }}
            onClick={(e) => {
              e.preventDefault();
              Navigation?.NavigateToExternalWeb?.(copy.support.url);
            }}
          >
            {copy.support.link}
          </a>
        </PanelSectionRow>
      </PanelSection>
    </>
  );
}

/** A bug in here must not take the whole Quick Access Menu with it. */
class Guard extends Component<{ children: ReactNode }, { failed: boolean }> {
  state = { failed: false };
  static getDerivedStateFromError() {
    return { failed: true };
  }
  render() {
    if (!this.state.failed) return this.props.children;
    const t = copy.errors.other;
    return (
      <PanelSection title={t.title}>
        <PanelSectionRow>
          <Text>{copy.errors.no_backend.body}</Text>
        </PanelSectionRow>
      </PanelSection>
    );
  }
}

/** Icon with a dot while a conflict waits. Nothing pops up over a game. */
function Icon({ store }: { store: Store }) {
  const { badge } = usePanel(store);
  return (
    <span style={{ position: "relative", display: "inline-flex" }}>
      <FaSave />
      {badge > 0 && (
        <span
          style={{ position: "absolute", top: "-3px", right: "-3px", width: "8px", height: "8px", borderRadius: "50%", background: COLOURS.warning }}
        />
      )}
    </span>
  );
}

export default definePlugin(() => {
  const store = new Store(backend, (t) => {
    toaster.toast(t);
  });
  store.start();
  return {
    name: copy.name,
    titleView: <div className={staticClasses.Title}>{copy.name}</div>,
    content: (
      <Guard>
        <Panel store={store} />
      </Guard>
    ),
    icon: <Icon store={store} />,
    onDismount() {
      store.stop();
    },
  };
});
