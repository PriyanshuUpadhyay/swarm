import { lazy, Suspense, useContext, useEffect, useState, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { usePanelRef, useDefaultLayout } from "react-resizable-panels";
import { toast } from "sonner";
import { showError, shownErrors } from "./errors";
import { CopyIcon, TerminalIcon } from "lucide-react";
import { forgetToken } from "../core/api";
import type { App } from "../core/app";
import { boot, NO_TOKEN, savedStore } from "../core/boot";
import { shortId } from "../core/route";
import { Changes } from "../core/changes";
import { ResizableHandle, ResizablePanel, ResizablePanelGroup } from "../components/ui/resizable";
import { Toaster } from "../components/ui/sonner";
import { TooltipProvider } from "../components/ui/tooltip";
import "../styles.css";
import { PanelToggles, WorkspacePanel } from "./changes";
import { AskDialog, Home, WorkspaceLanding } from "./home";
import { ComposerOverlay, useNewChat } from "./composer-new";
import { StartingView } from "./starting-view";
import { composerInPage } from "../core/new-chat";
import { LifecycleDialogs } from "./lifecycle";
import { SettingsDialog } from "./settings";
import { LoadFailed } from "./load-failed";
import { SkillsDialog } from "./skills";
import { BranchPicker, Palette } from "./palette";
import { PaneStrip } from "./panes";
import { Sidebar } from "./sidebar";
import { SidebarRail } from "./sidebar-rail";
import { Flow } from "./flow";
import { BranchBar } from "./branch-bar";
import { store } from "./store";
import { TabStrip } from "./tabs";
import { applyAppearance, chooseTheme, followAppearance, useTheme } from "./appearance";
import { copyText } from "./copy";
import { OPEN_BACKGROUND, pickedKey, type OpenBackgroundDetail } from "../core/background";
import { BackgroundLists } from "./background-line";
import { Offline } from "./status";
import { writeStore } from "../core/app-types";
import { watchUpdates } from "./update";

// Sidebar side and width stay in this browser until P3b adds their owner choices.
const SIDE_KEY = "swarm.sidebar.side";
const railMedia = window.matchMedia("(width < 1024px)");
const subscribeRail = (change: () => void) => {
  railMedia.addEventListener("change", change);
  return () => railMedia.removeEventListener("change", change);
};
const showRail = () => railMedia.matches;
// ⌘B and ⇧⌘B are registered before the panel exists; Root points them at it.
const frame = { toggle: () => {}, move: () => {} };
// ⌘J likewise; ChatColumn points it at the background panel. Open or not stays in this browser.
const backgroundPanel = { toggle: () => {} };
const BACKGROUND_KEY = "swarm.background.open";
// xterm is large, so the panel loads at its first ⌘J.
const BackgroundPanel = lazy(() => import("./background").then((m) => ({ default: m.BackgroundPanel })));

function Root({ app, changes }: { app: App; changes: Changes }) {
  useEffect(() => app.start(), [app]);
  useEffect(() => followAppearance(app), [app]);
  useEffect(() => watchUpdates(app), [app]);
  const theme = useTheme();
  const offline = useSyncExternalStore(app.subscribe, () => app.view.reconnecting);
  const flow = useSyncExternalStore(app.subscribe, () => app.view.surface === "flow");
  const [flowCount, setFlowCount] = useState<number | null>(null);
  const sidebar = usePanelRef();
  const narrow = useSyncExternalStore(subscribeRail, showRail);
  const [side, setSide] = useState(() => store.getItem(SIDE_KEY) === "right" ? "right" : "left");
  useEffect(() => {
    frame.toggle = () => {
      if (showRail()) return;
      const panel = sidebar.current;
      if (panel?.isCollapsed()) panel.expand();
      else panel?.collapse();
    };
    frame.move = () =>
      setSide((s) => {
        const next = s === "left" ? "right" : "left";
        store.setItem(SIDE_KEY, next);
        return next;
      });
  }, [sidebar]);
  const layout = useDefaultLayout({ id: "swarm.layout", storage: store, panelIds: ["side-panel", "main-panel"] });

  const side_ = (
    <ResizablePanel
      key="side"
      id="side-panel"
      panelRef={sidebar}
      defaultSize="264px"
      minSize="180px"
      maxSize="560px"
      collapsible
      groupResizeBehavior="preserve-pixel-size"
    >
      {narrow ? <SidebarRail app={app} flowCount={flowCount} /> : <Sidebar app={app} flowCount={flowCount} />}
    </ResizablePanel>
  );
  const main = (
    <ResizablePanel key="main" id="main-panel" minSize="360px">
      <Main app={app} changes={changes} onFlowCount={setFlowCount} />
    </ResizablePanel>
  );
  return (
    <TooltipProvider>
      <Offline.Provider value={offline}>
        {flow && <a href="#flow-main" className="sr-only focus:not-sr-only focus:absolute focus:z-50 focus:rounded-md focus:border focus:border-border focus:bg-surface focus:px-3 focus:py-2 focus:outline-2 focus:outline-ring"
          onClick={(event) => { event.preventDefault(); document.getElementById("flow-main")?.focus(); }}>Skip to Flow</a>}
        {/* Keep both panels registered so their pixel sizes survive the breakpoint. */}
        <ResizablePanelGroup key={side} orientation="horizontal" data-side={side} data-rail={narrow || undefined}
          defaultLayout={layout.defaultLayout} onLayoutChanged={narrow ? undefined : layout.onLayoutChanged}>
          {side === "left" && side_}
          {side === "right" && main}
          <ResizableHandle disabled={narrow} hidden={narrow} />
          {side === "left" && main}
          {side === "right" && side_}
        </ResizablePanelGroup>
        <Palette app={app} />
        <BranchPicker app={app} />
        <AskDialog app={app} />
        <LifecycleDialogs app={app} />
        <SettingsDialog app={app} />
        <SkillsDialog app={app} />
        <Toaster theme={theme} position="bottom-right" />
      </Offline.Provider>
    </TooltipProvider>
  );
}

/** The open chat, else the selected workspace's landing, else Home; the workspace panel beside it. */
function Main({ app, changes, onFlowCount }: { app: App; changes: Changes; onFlowCount: (count: number | null) => void }) {
  const surface = useSyncExternalStore(app.subscribe, () => app.view.surface);
  const openId = useSyncExternalStore(app.subscribe, () => app.view.openId);
  // A starting chat shows its steps until the owner moves away (ADR 0149).
  const start = useNewChat(app, () => app.newChat.shown());
  const workspace = useSyncExternalStore(app.subscribe, () => app.view.workspace);
  const reconnecting = useContext(Offline);
  const lastUpdate = useSyncExternalStore(app.subscribe, () => app.view.reconnecting ? app.view.lastStreamUpdate : null);
  // Home and a workspace that takes new chats show the composer in the page; elsewhere ⌘N opens it over the view.
  const inPage = useSyncExternalStore(app.subscribe, () => composerInPage(app.view));

  return (
    <div className="flex h-full min-w-0 flex-col">
      {reconnecting && <ReconnectBanner lastUpdate={lastUpdate} />}
      {surface === "flow" ? (
        <div id="flow-main" tabIndex={-1} className="relative flex min-h-0 min-w-0 flex-1 flex-col outline-none">
          {start ? <StartingView app={app} start={start} /> : <Flow app={app} onCount={onFlowCount} />}
          {!start && <ComposerOverlay app={app} />}
        </div>
      ) : <ChatMain app={app} changes={changes} openId={openId} workspace={workspace} start={start} inPage={inPage} />}
    </div>
  );
}

function ChatMain({ app, changes, openId, workspace, start, inPage }: {
  app: App; changes: Changes; openId: string | null; workspace: string | null;
  start: ReturnType<App["newChat"]["shown"]>; inPage: boolean;
}) {
  return (
    <>
      {(workspace || openId) && (
        <div className="flex min-w-0">
          <div className="min-w-0 flex-1">{workspace && <TabStrip app={app} />}</div>
          {openId && <ChatId id={openId} short={shortId(openId, app.chatIds())} />}
          {openId && <button type="button" className="icon-btn self-center" aria-label="Terminal and background tasks" title="Terminal and background tasks (⌘J)" onClick={() => backgroundPanel.toggle()}><TerminalIcon /></button>}
          <PanelToggles changes={changes} />
        </div>
      )}
      {workspace && openId && <BranchBar app={app} workspace={workspace} />}
      <div className="flex min-h-0 flex-1">
        <div className="relative flex min-w-0 flex-1 flex-col">
          {start ? <StartingView app={app} start={start} /> : openId ? <ChatColumn app={app} openId={openId} /> : workspace ? <WorkspaceLanding app={app} /> : <Home app={app} />}
          {!inPage && !start && <ComposerOverlay app={app} />}
        </div>
        <WorkspacePanel app={app} changes={changes} />
      </div>
    </>
  );
}

const lastUpdateClock = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit", second: "2-digit", hourCycle: "h23" });

function ReconnectBanner({ lastUpdate }: { lastUpdate: number | null }) {
  const at = lastUpdate === null ? null : new Date(lastUpdate);
  return (
    <div role="status" data-testid="reconnecting" className="flex h-7 shrink-0 items-center justify-between gap-2 border-b border-waiting/40 bg-waiting/10 px-3 text-sm">
      <span className="min-w-0 truncate">Reconnecting… Live updates have stopped.</span>
      {at && <span className="shrink-0 text-muted-foreground">last update <time className="font-mono" dateTime={at.toISOString()}>{lastUpdateClock.format(at)}</time></span>}
    </div>
  );
}

/** The open chat over the ⌘J panel of its agents and background tasks (ADR 0104). */
function ChatColumn({ app, openId }: { app: App; openId: string }) {
  const [open, setOpen] = useState(() => store.getItem(BACKGROUND_KEY) === "1");
  const [focusRequest, setFocusRequest] = useState({ session: openId, seq: 0 });
  const [pick, setPick] = useState(0);
  // The chat-end line's Open: show the panel on that task's row.
  useEffect(() => {
    const onOpen = (e: Event) => {
      const { session, key } = (e as CustomEvent<OpenBackgroundDetail>).detail;
      if (session !== openId) return;
      store.setItem(BACKGROUND_KEY, "1");
      // The panel reads its picked row when it mounts, so a new key remounts it on that row.
      writeStore(pickedKey(session), key);
      setOpen(true);
      setPick((n) => n + 1);
    };
    window.addEventListener(OPEN_BACKGROUND, onOpen);
    return () => window.removeEventListener(OPEN_BACKGROUND, onOpen);
  }, [openId]);
  useEffect(() => {
    backgroundPanel.toggle = () =>
      setOpen((was) => {
        store.setItem(BACKGROUND_KEY, was ? "0" : "1");
        if (!was) setFocusRequest((n) => ({ session: openId, seq: n.seq + 1 }));
        return !was;
      });
    return () => {
      backgroundPanel.toggle = () => {};
    };
  }, [openId]);
  // The ids must be the panels that mount, so each set keeps its own saved layout.
  const layout = useDefaultLayout({ id: "swarm.background", storage: store, panelIds: open ? ["chat-panel", "background-panel"] : ["chat-panel"] });
  return (
    <BackgroundLists app={app} session={openId}>
      <ResizablePanelGroup orientation="vertical" defaultLayout={layout.defaultLayout} onLayoutChanged={layout.onLayoutChanged}>
        <ResizablePanel id="chat-panel" minSize="160px">
          <div className="flex h-full min-h-0 flex-col">
            <PaneStrip app={app} />
          </div>
        </ResizablePanel>
        {open && <ResizableHandle className="h-px w-full after:inset-x-0 after:inset-y-auto after:top-1/2 after:left-0 after:h-[7px] after:w-full after:translate-x-0 after:-translate-y-1/2" />}
        {open && (
          <ResizablePanel id="background-panel" defaultSize="280px" minSize="120px">
            <LoadFailed key={openId} what="background panel">
              <Suspense fallback={<p role="status" className="p-3 text-sm text-muted-foreground">Loading…</p>}>
                <BackgroundPanel key={pick} app={app} session={openId} focusRequest={focusRequest.session === openId ? focusRequest.seq : 0} />
              </Suspense>
            </LoadFailed>
          </ResizablePanel>
        )}
      </ResizablePanelGroup>
    </BackgroundLists>
  );
}

/** The open chat's short id, as the URL and `swarm` name it; a click copies the full id. */
function ChatId({ id, short }: { id: string; short: string }) {
  return (
    <button
      type="button"
      className="flex shrink-0 items-center gap-1 self-center px-2 font-mono text-xs text-muted-foreground hover:text-foreground"
      aria-label={`Copy chat id ${id}`}
      title="Copy chat id"
      onClick={() => void copyText(id, "chat id")}
    >
      {short}
      <CopyIcon className="size-3" aria-hidden />
    </button>
  );
}

applyAppearance();
const app = boot();
const changes = typeof app === "string" ? null : new Changes(app);
if (typeof app !== "string") {
  app.registry.add(...changes!.commands());
  app.notice = (text, error, action) => (error ? showError(text) : toast(text, action ? { action: { label: action.label, onClick: action.run } } : undefined));
  // A failed report is dropped, so it never shows an error of its own.
  shownErrors.report = (text) => void app.api.post("/api/ui-error", { text, page: location.pathname }).catch(() => {});
  // A token that the server refuses is forgotten, so the next link that swarm ui opens saves its own.
  app.unauthorized = () => {
    forgetToken(savedStore());
    root.render(<p className="p-6 text-muted-foreground">{NO_TOKEN}</p>);
  };
  app.registry.add(
    { id: "sidebar.toggle", title: "Toggle Sidebar", chord: "Meta+B", run: () => frame.toggle() },
    { id: "sidebar.move", title: "Move Sidebar to Other Side", chord: "Shift+Meta+B", run: () => frame.move() },
    { id: "panel.background", title: "Toggle Agents and Background Tasks", chord: "Meta+J", when: () => app.surface === "chats" && app.openId !== null, run: () => backgroundPanel.toggle() },
  );
  for (const t of ["system", "light", "dark"] as const)
    app.registry.add({ id: `theme.${t}`, title: `Theme: ${t[0].toUpperCase()}${t.slice(1)}`, run: () => chooseTheme(app, t) });
}
const root = createRoot(document.getElementById("root")!);
root.render(typeof app === "string" ? <p className="p-6 text-muted-foreground">{app}</p> : <Root app={app} changes={changes!} />);
