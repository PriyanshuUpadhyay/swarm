// Framework-free app state. React reads the last changed state through the store.

import { Api, type RowFrame, type Snapshot } from "./api";
import { installKeys, Registry } from "./commands";
import { whenPainted } from "./perf";
import { focusOpenedChat, keepFocus } from "./focus";
import { chatFromPath, FLOW_PATH } from "./route";
import { createStore } from "./store";
import { type HistoryEntry } from "./history";
import { Lifecycle } from "./lifecycle";
import { type SkillPick } from "./slash";
import { Settings } from "./settings";
import { Skills } from "./skills";
import { Notices } from "./notices";
import { Notes } from "./notes";
import { NewChat } from "./new-chat";
import { chatRows, type NavRow, type Tabs, type TreeName, type TreeView } from "./nav";
import { type Chat, type Input, type Find, type Pane, type Strip, type Reader, type Ask, NO_FIND, NO_CELLS, NO_PANE } from "./app-types";
import { AppNavigation } from "./app-navigation";
import { AppSidebar } from "./app-sidebar";
import { AppReader } from "./app-reader";
import { AppComposer } from "./app-composer";
import { AppPanes } from "./app-panes";
import { AppStream } from "./app-stream";
import { AppActions } from "./app-actions";
import { FlowFeed } from "./flow-feed";

type AppState = {
  snapshot: Snapshot | null;
  tree: TreeView | null;
  treeName: TreeName;
  rows: NavRow[];
  selected: string | null;
  marked: ReadonlySet<string>;
  openId: string | null;
  workspace: string | null;
  tabs: Tabs | null;
  surface: "chats" | "flow";
  paletteOpen: boolean;
  branchPicking: boolean;
  asking: Ask | null;
  error: string | null;
  reconnecting: boolean;
  lastStreamUpdate: number | null;
  chair: Pane;
  strip: Strip;
};

const initialSurface = (): "chats" | "flow" => typeof location !== "undefined" && location.pathname === FLOW_PATH ? "flow" : "chats";
const emptyStrip = (): Strip => ({ cells: NO_CELLS, panes: new Map(), focused: null, zoomed: null, reveal: null, revealSeq: 0 });

export class App {
  readonly navigation = new AppNavigation(this);
  readonly sidebar = new AppSidebar(this);
  readonly reading = new AppReader(this);
  readonly composing = new AppComposer(this);
  readonly panes = new AppPanes(this);
  readonly streaming = new AppStream(this);
  readonly actions = new AppActions(this);
  readonly flow: FlowFeed;

  readonly registry = new Registry();
  /** Projects, switch model, archive, delete and Archived chats (S3). */
  readonly life = new Lifecycle(this);
  /** Usage meters and Settings (S5). */
  readonly settings = new Settings(this);
  /** The kit's blocks and skills (ADR 0111). */
  readonly skills = new Skills(this);
  /** The new chat composer and the chats it starts (ADR 0149). */
  readonly newChat = new NewChat(this);
  /** Whether macOS lets swarm's notices through (ADR 0102). */
  readonly notices = new Notices(this);
  /** Notes on agent replies, put in the message box as one message (ADR 0162). */
  readonly notes = new Notes(this);
  /** Writes for the next notification; subscribers read the last published snapshot. */
  readonly draft: AppState = {
    snapshot: null,
    tree: null,
    treeName: "workspaces",
    rows: [],
    selected: null,
    marked: new Set<string>(),
    openId: null,
    workspace: null,
    tabs: null,
    surface: initialSurface(),
    paletteOpen: false,
    branchPicking: false,
    asking: null,
    error: null,
    reconnecting: false,
    lastStreamUpdate: null,
    chair: NO_PANE,
    strip: emptyStrip(),
  };
  private readonly store = createStore<Readonly<App["draft"]>>({ ...this.draft });
  get state() { return this.store.state; }
  subscribe = this.store.subscribe;

  snapshotReceivedAt = 0;
  archivedTree: TreeView | null = null;
  /** Fold presses the server has not confirmed yet, by fold id. */
  folds = new Map<string, boolean>();
  /** The choices revision of the last read or write. Writes go one at a time, each on the last. */
  revision: string | null = null;
  writes: Promise<unknown> = Promise.resolve();
  writing = 0;
  /** Bumped by each write, so a read that started before it does not take back its revision. */
  writeSeq = 0;
  restored = false;
  /** The chat that the page's URL named when it opened (ADR 0088), and whether the URL has
   *  followed the open chat yet; the first follow replaces the URL and later ones push. */
  urlChat = typeof location === "undefined" ? null : chatFromPath(location.pathname);

  // A replaced chat can still be the history entry that Back from Flow visits.
  replacedBehindFlow: string | null = null;
  urlFollowed = false;
  /** Bumped by each move between chats, so a slow workspace step does not undo a newer one. */
  navSeq = 0;
  chats = new Map<string, Chat>();
  lru: string[] = [];
  streamId: string | null = null;
  /** The server build of the first stream; a later stream from another build reloads the page. */
  serverBuild: string | null = null;
  sentKeys = "";
  pending = new Map<string, (RowFrame | { live: Record<string, unknown> })[]>();
  find: Find = NO_FIND;
  /** The chat that Find searches: the focused pane's when Find opened, else the chair's. */
  findId: string | null = null;
  findVersion = "";
  frame = 0;
  snapshotBusy: Promise<void> | null = null;
  snapshotAgain = false;
  inputs = new Map<string, Input>();
  drafts = new Map<string, string>();
  picks = new Map<string, SkillPick[]>();
  histories = new Map<string, HistoryEntry[]>();
  stashes = new Map<string, string>();
  /** Chat ids of the child columns on screen. Only these follow their logs. */
  visible = new Set<string>();
  unarchiving = new Set<string>();
  images = new Map<string, Promise<string>>();
  readers = new Map<string | undefined, Reader>();
  /** Shows a short message to the owner; the view layer sets it (a toast). */
  notice: (text: string, error?: boolean, action?: { label: string; run: () => void }) => void = () => {};
  /** The server refused the token. */
  unauthorized: () => void = () => {};

  constructor(readonly api: Api) {
    this.flow = new FlowFeed(api);
    this.registry.add(...this.actions.commands(), ...this.settings.commands(), ...this.skills.commands());
  }

  notify() {
    this.flow.setOpen(this.draft.surface === "flow");
    this.navigation.followUrl();
    this.panes.refresh();
    const { tabs, workspace } = this.draft;
    this.store.set({ ...this.draft, tabs: tabs?.workspace === workspace ? tabs : null });
  }

  start(): () => void {
    window.__swarmPerf = [];
    const uninstall = installKeys(this.registry);
    const unkeep = keepFocus();
    this.navigation.focusOpened = focusOpenedChat;
    const abort = new AbortController();
    this.flow.start(abort.signal, this.draft.surface === "flow");
    addEventListener("popstate", () => this.navigation.followHistory(location.pathname), { signal: abort.signal });
    if (location.pathname === "/setup") this.settings.show("setup");
    // Closing Setup & doctor gives the URL back to the open chat.
    abort.signal.addEventListener("abort", this.settings.subscribe(() => this.navigation.followUrl()));
    void this.navigation.refreshSnapshot().then(() => {
      whenPainted(
        () => document.querySelector(':is([data-testid="sidebar"], [data-testid="sidebar-rail"])[data-loaded="true"]') !== null,
        () => (window.__swarmReady = true),
      );
    });
    void this.streaming.connect(abort.signal);
    return () => {
      uninstall();
      unkeep();
      abort.abort();
    };
  }

  shownChat() {
    return this.draft.surface === "chats" ? this.draft.openId : null;
  }

  /** Whether the sidebar lists the chat. */
  listsChat(session: string) {
    return chatRows(this.draft.tree).some((r) => r.selection?.chat === session);
  }

  /** Every session id that the snapshot lists. */
  chatIds(): string[] {
    return this.draft.snapshot?.sessions.map((s) => s.id) ?? [];
  }

  /** A session's snapshot row and its agents. */
  agentsOf(session: string) {
    return { info: this.draft.snapshot?.sessions.find((s) => s.id === session), agents: this.draft.snapshot?.agents[session] ?? [] };
  }
}
