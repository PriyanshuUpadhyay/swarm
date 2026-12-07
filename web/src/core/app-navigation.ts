import { ApiError } from "./api";
import { measure, type PerfKind } from "./perf";
import { chatFromPath, chatPath, FLOW_PATH, resolveChat, shortId } from "./route";
import { chatRows, currentRow, navRows, workspaceOf, workspaceRow, workspaceSection, type ChoiceOp, type Tab, type Tabs } from "./nav";
import { message, markable } from "./app-types";
import type { App } from "./app";

import { loadNav, readCloseStrip, type NavRead } from "./app-nav-read";

const closeKey = (workspace: string, id: string) => JSON.stringify([workspace, id]);

export class AppNavigation {
  private closes: Promise<void> = Promise.resolve();
  private readonly queuedExplicit = new Set<string>();
  private closing: string | null = null;

  private keyboardFollow: { session: string; row: string } | null = null;
  // A fresh strip can still list an archived chat until the server prunes it.
  private leftChat: string | null = null;
  /** Puts the keyboard in a chat that opened. App.start sets it (focusOpenedChat), so the node
   *  tests run with no DOM. */
  focusOpened: (session: string, byKey: boolean, current: () => boolean) => void = () => {};

  constructor(private readonly app: App) {}

  stopKeyboardFollow() {
    this.keyboardFollow = null;
  }

  /** Points the URL at the visible surface, after restore for the chat view. */
  followUrl() {
    if (typeof location === "undefined" || (!this.app.restored && this.app.draft.surface !== "flow")) return;
    // `/setup` names the Setup & doctor page while it is open.
    if (location.pathname === "/setup" && this.app.settings.state.open && this.app.settings.state.page === "setup") return;
    const path = this.app.draft.surface === "flow" ? FLOW_PATH : chatPath(this.app.draft.openId);
    if (location.pathname !== path) {
      if (this.app.urlFollowed) history.pushState(null, "", path + location.search);
      else history.replaceState(history.state, "", path + location.search);
    }
    this.app.urlFollowed = true;
  }

  followHistory(path: string) {
    const id = chatFromPath(path);
    if (!this.app.restored) this.app.urlChat = id;
    if (path === FLOW_PATH) return this.showFlow();

    const wasFlow = this.app.draft.surface === "flow";
    if (wasFlow && id && id === this.app.replacedBehindFlow) {
      this.app.replacedBehindFlow = null;
      this.app.draft.surface = "chats";
      // Back landed on the previous tab's entry. Keep this position in history.
      if (typeof history !== "undefined") history.replaceState(history.state, "", chatPath(this.app.draft.openId) + location.search);
      this.app.notify();
      return;
    }

    // A root entry can be the workspace landing, not just Home.
    if (wasFlow && !id && this.app.draft.openId) return this.showHome();
    this.app.draft.surface = "chats";
    const chat = id && resolveChat(id, this.app.chatIds());
    if (chat) this.openChat(chat, undefined, { history: false, write: !wasFlow || chat !== this.app.draft.openId });
    else if (this.app.draft.openId) this.leaveChat(this.app.draft.openId);
    else this.app.notify();
  }

  /** Flow is not a tab or a saved sidebar selection. */
  showFlow() {
    if (this.app.draft.surface !== "flow") this.app.replacedBehindFlow = null;
    this.app.navSeq++;
    this.app.draft.surface = "flow";
    this.app.urlFollowed = true;
    this.app.notify();
  }

  refreshSnapshot(): Promise<void> {
    if (this.app.snapshotBusy) {
      this.app.snapshotAgain = true;
      return this.app.snapshotBusy;
    }
    this.app.snapshotBusy = (async () => {
      do {
        this.app.snapshotAgain = false;
        try {
          const [snap, read] = await Promise.all([this.app.api.snapshot(), loadNav(this.app)]);
          this.app.streaming.applySnapshot(snap);
          this.afterNav(read);
          this.app.draft.error = null;
        } catch (err) {
          this.app.draft.error = String(err);
          if (err instanceof ApiError && err.status === 401) this.app.unauthorized();
        }
        this.app.notify();
      } while (this.app.snapshotAgain);
      this.app.snapshotBusy = null;
    })();
    return this.app.snapshotBusy;
  }

  /** After each tree: the first one restores the owner's last chat. A chat is marked seen only when
   *  it is selected (`selected_chat`). */
  afterNav(read: NavRead | null) {
    const { draft } = this.app;
    const tree = draft.tree;
    if (!tree) return;
    const follow = this.keyboardFollow;
    if (follow) {
      if (draft.openId !== follow.session || draft.selected !== follow.row) this.keyboardFollow = null;
      else {
        const chat = draft.rows.find((row) => row.kind === "chat" && row.row.selection?.chat === follow.session);
        if (chat) {
          draft.selected = chat.id;
          this.keyboardFollow = null;
        }
      }
    }
    if (!draft.selected || !draft.rows.some((r) => r.id === draft.selected)) draft.selected = currentRow(draft.rows, draft.openId, draft.workspace, draft.treeName === "workspaces" ? tree : null) ?? draft.rows[0]?.id ?? null;
    // A picked chat that left the tree (archived, ended elsewhere) must not come back picked.
    const kept = new Set(draft.rows.filter((r) => draft.marked.has(r.id) && markable(r)).map((r) => r.id));
    if (kept.size !== draft.marked.size) draft.marked = kept;
    if (!this.app.restored) {
      this.app.restored = true;
      const asked = this.app.urlChat && resolveChat(this.app.urlChat, this.app.chatIds());
      if (this.app.urlChat && !asked) this.app.notice("This chat link is unavailable. The chat may be archived or removed.", true);
      const row = chatRows(tree).find((r) => r.id === tree.selectedRow) ??
        tree.sections.flatMap((s) => s.rows).find((r) => r.id === tree.selectedRow);
      if (asked && !draft.openId) {
        this.openChat(asked, undefined, { keepSurface: true, write: draft.surface !== "flow" });
        void this.refreshSnapshot();
      } else if (!draft.openId && !draft.workspace) {
        if (row?.selection?.chat) this.openChat(row.selection.chat, undefined, { write: false, keepSurface: true });
        else if (tree.selectedRow && workspaceRow(tree, tree.selectedRow)) draft.workspace = tree.selectedRow;
        if (draft.workspace) void this.refreshSnapshot();
      }
    }
    const tabs = draft.tabs;
    // The snapshot can finish after the strip, so freshness is checked after both reads.
    if (draft.surface !== "flow" && read && this.app.writing === 0 && read.writeSeq === this.app.writeSeq && read.navSeq === this.app.navSeq
      && tree.view === "workspaces" && draft.workspace && read.workspace === draft.workspace
      && tabs?.workspace === draft.workspace && tabs.selectedChat && tabs.selectedChat !== draft.openId
      && tabs.selectedChat !== this.leftChat
      && tabs.tabs.some((tab) => tab.session === tabs.selectedChat)
      && !tabs.tabs.some((tab) => tab.session === draft.openId)) {
      this.openChat(tabs.selectedChat, undefined, { write: false });
    }
  }

  /** Writes one owner choice after the writes before it, on the newest revision. A refused write
   *  (a stale revision from another writer, or a bad target) shows its error and reloads the tree;
   *  nothing retries, so a choice never lands on a state the owner did not see. */
  choose(op: ChoiceOp): Promise<boolean> {
    this.app.writing++;
    const run = this.app.writes.then(async () => {
      try {
        if (this.app.revision === null) throw new Error("The sidebar has not loaded yet.");
        const done = await this.app.api.choice(this.app.revision, op);
        this.app.revision = done.revision;
        this.app.writeSeq++;
        return true;
      } catch (err) {
        this.app.folds.clear();
        this.app.draft.rows = navRows(this.app.draft.treeName === "archived" ? this.app.archivedTree : this.app.draft.tree, this.app.folds);
        this.app.notice(
          err instanceof ApiError && err.status === 409 ? "Your choices changed elsewhere. The list was reloaded; try again." : message(err),
          true,
        );
        void this.refreshSnapshot();
        return false;
      } finally {
        this.app.writing--;
      }
    });
    this.app.writes = run;
    return run;
  }

  /** Home: no workspace and no chat. It is not saved; a reload opens the last chat. */
  showHome(keepSurface = false) {
    if (!keepSurface) this.app.draft.surface = "chats";
    this.app.navSeq++;
    this.app.panes.leavePanes("");
    this.app.draft.openId = null;
    this.app.draft.workspace = null;
    this.app.notify();
  }

  /** A workspace row, ⌃⌘↓ or ⌃⌘↑: the workspace's remembered chat, else its landing
   *  (SessionsWindowModel.selectWorkspace). */
  async selectWorkspace(path: string, e?: KeyboardEvent) {
    const seq = ++this.app.navSeq;
    if (this.app.draft.tree && !(await this.choose({ op: "selected_chat", workspace: path, chat: null }))) return;
    let tabs: Tabs | null = null;
    try {
      tabs = (await this.app.api.tabs(path)).view;
    } catch {
      // No strip: the landing shows.
    }
    if (seq !== this.app.navSeq) return;
    if (tabs) this.app.draft.tabs = tabs;
    if (tabs?.selectedChat) return this.openChat(tabs.selectedChat, e);
    this.app.draft.surface = "chats";
    this.app.panes.leavePanes("");
    this.app.draft.openId = null;
    this.app.draft.workspace = path;
    if (this.app.draft.rows.some((r) => r.id === path)) this.app.draft.selected = path;
    this.app.notify();
  }

  /** An archived chat leaves the page; its workspace's landing shows. */
  leaveChat(session: string) {
    if (this.app.draft.openId !== session) return;
    this.leftChat = session;
    this.app.navSeq++;
    this.app.panes.leavePanes("");
    this.app.draft.openId = null;
    this.app.notify();
  }

  /** An archived or deleted workspace leaves the page; Home shows. */
  leaveWorkspace(workspace: string) {
    if (this.app.draft.workspace === workspace) this.showHome(true);
  }

  /** A chat's title as the tree lists it. */
  chatTitle(session: string): string {
    // A chat under a folded row or "… N more" has no sidebar row, so its tab names it.
    return chatRows(this.app.draft.tree).find((r) => r.selection?.chat === session)?.title ?? this.app.draft.tabs?.tabs.find((t) => t.session === session)?.title ?? shortId(session, this.app.chatIds());
  }

  /** Opens a chat: its tab, the owner's selected chat, and its transcript. `write: false` only
   *  shows it (a restore at start); `history: false` keeps the tab history order (⌃Tab). */
  openChat(sessionId: string, e?: KeyboardEvent, opts: { write?: boolean; history?: boolean; keepSurface?: boolean } = {}) {
    const { draft } = this.app;
    if (!opts.keepSurface) draft.surface = "chats";
    const hidden = draft.surface === "flow";
    if (hidden && draft.openId !== sessionId) this.app.replacedBehindFlow ??= draft.openId;
    if (this.leftChat === sessionId) this.leftChat = null;
    const seq = hidden ? this.app.navSeq : ++this.app.navSeq;
    const kind: PerfKind = this.app.lru.includes(sessionId) ? "switch" : "open";
    if (draft.openId !== sessionId) this.app.panes.leavePanes(sessionId);
    draft.openId = sessionId;

    const workspace = workspaceOf(draft.tree, draft.snapshot, sessionId);
    const moved = workspace !== null && workspace !== draft.workspace;
    if (workspace) draft.workspace = workspace;
    // A restore leaves the keyboard row where it was.
    this.keyboardFollow = null;
    if (opts.write !== false) {
      const row = currentRow(draft.rows, sessionId, draft.workspace, draft.treeName === "workspaces" ? draft.tree : null);
      if (row !== null) {
        draft.selected = row;
        this.keyboardFollow = { session: sessionId, row };
      }
    }

    if (workspace && this.app.revision !== null && opts.write !== false) {
      // Open the tab before selecting it. Only a workspace change opens its project.
      const project = workspaceRow(draft.tree, workspace)?.projectPath;
      const section = workspaceSection(draft.tree?.sections ?? [], workspace, project);
      // The choice queue orders expansion before the tab writes and shows a refused write.
      if (moved && section && !section.expanded) void this.choose({ op: "expand", id: section.collapseId });
      void this.choose({ op: "open_tab", workspace, chat: sessionId });
      void this.choose({ op: "selected_chat", workspace, chat: sessionId, recording_history: opts.history !== false });
    } else if (moved) void this.refreshSnapshot();

    this.app.reading.touch(sessionId);
    let chat = this.app.chats.get(sessionId);
    if (!chat) {
      chat = this.app.reading.newChat(sessionId);
      chat.loaded = false;
      this.app.panes.loadChair(chat);
    } else this.app.streaming.syncSubscriptions();
    this.app.notify();
    if (draft.surface === "chats" && (opts.write !== false || typeof document === "undefined" || document.activeElement === document.body)) this.focusOpened(sessionId, e !== undefined && e.key !== "Enter", () => this.app.navSeq === seq && draft.openId === sessionId);
    if (e) measure(kind, sessionId, e.timeStamp, () => this.app.reading.transcriptPainted(sessionId));
  }

  /** ⌃⌘↓ / ⌃⌘↑ go to the next or previous workspace, wrapping. */
  stepWorkspace(delta: number, e?: KeyboardEvent) {
    const tree = this.app.draft.tree;
    if (!tree) return;
    const paths = this.app.draft.rows.flatMap((r) => r.row?.selection?.workspace ? [r.row.selection.workspace] : []);
    const withChats = new Set(chatRows(tree).map((row) => row.selection?.workspace));
    const list = [...new Set([...paths, ...Object.keys(tree.workspaces)])].filter((path) => withChats.has(path) && workspaceRow(tree, path)?.archived === false);
    if (!list.length) return;
    const i = this.app.draft.workspace ? list.indexOf(this.app.draft.workspace) : -1;
    const next = i < 0 ? (delta < 0 ? list.length - 1 : 0) : (i + delta + list.length) % list.length;
    if (list[next] !== this.app.draft.workspace) void this.selectWorkspace(list[next], e);
  }

  /** Sessions of closed tabs, the last closed at the end, for ⇧⌘T. */
  closedTabs: string[] = [];

  private stripTabs(): Tab[] {
    const tabs = this.app.draft.tabs;
    return tabs && tabs.workspace === this.app.draft.workspace ? tabs.tabs.filter((t) => t.pending === null) : [];
  }

  /** ⌘1-8 pick a tab by strip order; ⌘9 picks the last. */
  pickChat(n: number, e?: KeyboardEvent) {
    const tabs = this.stripTabs();
    const tab = n === 9 ? tabs.at(-1) : tabs.at(n - 1);
    if (tab && tab.session !== this.app.draft.openId) this.openChat(tab.session, e);
  }

  /** ⇧⌘] / ⇧⌘[ step through the tabs, wrapping (PaneSearch.step). */
  stepChat(delta: number, e?: KeyboardEvent) {
    const tabs = this.stripTabs();
    if (!tabs.length) return;
    const i = tabs.findIndex((t) => t.session === this.app.draft.openId);
    const next = i < 0 ? (delta < 0 ? tabs.length - 1 : 0) : (i + (delta % tabs.length) + tabs.length) % tabs.length;
    if (tabs[next].session !== this.app.draft.openId) this.openChat(tabs[next].session, e);
  }

  /** Records a successful archive beside closed tabs, with the same restore action for Undo. */
  rememberArchived(sessions: string[]) {
    this.closedTabs = [...this.closedTabs.filter((session) => !sessions.includes(session)), ...sessions];
    this.app.notice(sessions.length === 1 ? "Chat archived." : "Chats archived.", false, {
      label: "Undo", run: () => { for (const session of sessions) this.app.sidebar.unarchive(session); },
    });
  }

  /** ⇧⌘T reopens the last closed tab, as a browser does. A chat archived since its tab closed
   *  is unarchived. With no closed tab, the archived chats list opens. */
  reopenTab() {
    const session = this.closedTabs.pop();
    if (!session) return this.app.life.openClosed();
    if (this.app.listsChat(session)) return this.openChat(session);
    this.app.sidebar.unarchive(session);
  }

  /** ⌃Tab / ⌃⇧Tab go back and forth in the workspace's tab history. Cycling keeps the history
   *  order, or repeated presses would only toggle two chats. */
  stepRecent(delta: number, e?: KeyboardEvent) {
    const strip = this.app.draft.tabs?.workspace === this.app.draft.workspace ? this.app.draft.tabs : null;
    const key = delta < 0 ? strip?.previousRecent : strip?.nextRecent;
    const tab = strip?.tabs.find((t) => t.id === key && t.pending === null);
    if (tab && tab.session !== this.app.draft.openId) this.openChat(tab.session, e, { history: false });
  }

  /** ⌘W and a tab's ×. Closing the open tab shows the chat the server picks, else the landing.
   *  While a start or the composer is on screen, ⌘W acts on it, and never on the chat behind it.
   *  Flow has no tab to close. */
  closeTab(key?: string): Promise<void> {
    if (this.app.life.dialog("confirm")) return Promise.resolve();
    // A start's view draws over a hidden composer, so the start on screen goes first.
    const start = key ? null : this.app.newChat.shown();
    if (start) {
      if (start.error) this.app.newChat.dismiss(start.id);
      return Promise.resolve();
    }
    const composer = key ? null : this.app.newChat.composing();
    if (composer) {
      this.app.newChat.close(composer.text);
      return Promise.resolve();
    }
    if (this.app.draft.surface === "flow") return Promise.resolve();

    const workspace = this.app.draft.workspace;
    const tab = key ? this.stripTabs().find((t) => t.id === key) : undefined;
    if (key && (!workspace || !tab?.canHide)) return Promise.resolve();
    return this.queueTabClose(workspace && tab ? { workspace, tab } : undefined);
  }

  private queueTabClose(explicit?: { workspace: string; tab: Tab }): Promise<void> {
    const target = explicit ? closeKey(explicit.workspace, explicit.tab.id) : null;
    if (target && (this.closing === target || this.queuedExplicit.has(target))) return Promise.resolve();
    if (target) this.queuedExplicit.add(target);

    const run = this.closes.then(() => this.closeTabNow(explicit)).finally(() => {
      this.closing = null;
      if (target) this.queuedExplicit.delete(target);
    });
    this.closes = run.catch(() => {});
    return run;
  }

  private async closeTabNow(explicit?: { workspace: string; tab: Tab }) {
    // Repeated shortcuts follow the visible tab. An explicit × keeps its own target.
    if (!explicit && this.app.draft.surface === "flow") return;
    const workspace = explicit?.workspace ?? this.app.draft.workspace;
    const strip = this.app.draft.tabs;
    const tab = strip && strip.workspace === workspace
      ? strip.tabs.find((t) => t.pending === null && (explicit ? t.id === explicit.tab.id : t.session === this.app.draft.openId))
      : explicit?.tab;
    if (!workspace || !tab?.canHide) return;
    this.closing = closeKey(workspace, tab.id);

    const wasOpen = tab.session === this.app.draft.openId;
    const seq = wasOpen && this.app.draft.surface !== "flow" ? ++this.app.navSeq : this.app.navSeq;
    if (!(await this.choose({ op: "close_tab", workspace, chat: tab.id }))) return;
    this.closedTabs = [...this.closedTabs.filter((s) => s !== tab.session), tab.session];
    if (!wasOpen) return;

    this.finishTabClose(workspace, tab.session, seq, await readCloseStrip(this.app, workspace));
  }

  private finishTabClose(workspace: string, session: string, seq: number, next: Tabs | null) {
    if (this.app.draft.openId !== session || this.app.draft.workspace !== workspace) return;
    const keepSurface = this.app.draft.surface === "flow";
    if (seq !== this.app.navSeq && !keepSurface) return;
    if (next) this.app.draft.tabs = next;
    if (next?.selectedChat) return this.openChat(next.selectedChat, undefined, { keepSurface });

    if (keepSurface) this.app.replacedBehindFlow ??= session;
    this.app.panes.leavePanes("");
    this.app.draft.openId = null;
    this.app.notify();
  }
}
