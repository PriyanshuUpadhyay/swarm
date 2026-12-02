import type { App } from "./app";
import type { Tab, Tabs } from "./nav";

const CLOSE_READ_TIMEOUT_MS = 5_000;
const closeKey = (workspace: string, id: string) => JSON.stringify([workspace, id]);

export class AppTabs {
  private closes: Promise<void> = Promise.resolve();
  private readonly queuedExplicit = new Set<string>();
  private closing: string | null = null;

  constructor(private readonly app: App) {}

  private stripTabs(): Tab[] {
    return (this.app.tabs?.workspace === this.app.workspace ? this.app.tabs?.tabs : null)?.filter((t) => t.pending === null) ?? [];
  }

  /** ⌘1-8 pick a tab by strip order; ⌘9 picks the last. */
  pickChat(n: number, e?: KeyboardEvent) {
    const tabs = this.stripTabs();
    const tab = n === 9 ? tabs[tabs.length - 1] : tabs[n - 1];
    if (tab && tab.session !== this.app.openId) this.app.navigation.openChat(tab.session, e);
  }

  /** ⇧⌘] / ⇧⌘[ step through the tabs, wrapping (PaneSearch.step). */
  stepChat(delta: number, e?: KeyboardEvent) {
    const tabs = this.stripTabs();
    if (!tabs.length) return;
    const i = tabs.findIndex((t) => t.session === this.app.openId);
    const next = i < 0 ? (delta < 0 ? tabs.length - 1 : 0) : (i + (delta % tabs.length) + tabs.length) % tabs.length;
    if (tabs[next].session !== this.app.openId) this.app.navigation.openChat(tabs[next].session, e);
  }

  /** Records a successful archive beside closed tabs, with the same restore action for Undo. */
  rememberArchived(sessions: string[]) {
    this.app.closedTabs = [...this.app.closedTabs.filter((session) => !sessions.includes(session)), ...sessions];
    this.app.notice(sessions.length === 1 ? "Chat archived." : "Chats archived.", false, {
      label: "Undo", run: () => { for (const session of sessions) this.app.unarchive(session); },
    });
  }

  /** ⇧⌘T reopens the last closed tab, as a browser does. A chat archived since its tab closed
   *  is unarchived. With no closed tab, the archived chats list opens. */
  reopenTab() {
    const session = this.app.closedTabs.pop();
    if (!session) return this.app.life.openClosed();
    if (this.app.listsChat(session)) return this.app.navigation.openChat(session);
    this.app.sidebar.unarchive(session);
  }

  /** ⌃Tab / ⌃⇧Tab go back and forth in the workspace's tab history. Cycling keeps the history
   *  order, or repeated presses would only toggle two chats. */
  stepRecent(delta: number, e?: KeyboardEvent) {
    const strip = this.app.tabs?.workspace === this.app.workspace ? this.app.tabs : null;
    const key = delta < 0 ? strip?.previousRecent : strip?.nextRecent;
    const tab = strip?.tabs.find((t) => t.id === key && t.pending === null);
    if (tab && tab.session !== this.app.openId) this.app.navigation.openChat(tab.session, e, { history: false });
  }

  /** ⌘W and a tab's ×. Closing the open tab shows the chat the server picks, else the landing.
   *  While a start or the composer is on screen, ⌘W acts on it, and never on the chat behind it.
   *  Flow has no tab to close. */
  closeTab(key?: string): Promise<void> {
    if (this.app.life.state.confirm) return Promise.resolve();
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
    if (this.app.surface === "flow") return Promise.resolve();

    const workspace = this.app.workspace;
    const tab = key ? this.stripTabs().find((t) => t.id === key) : undefined;
    if (key && (!workspace || !tab?.canHide)) return Promise.resolve();
    const explicit = workspace && tab ? { workspace, tab } : undefined;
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
    if (!explicit && this.app.surface === "flow") return;
    const workspace = explicit?.workspace ?? this.app.workspace;
    const strip = this.app.tabs;
    const tab = strip && strip.workspace === workspace
      ? strip.tabs.find((t) => t.pending === null && (explicit ? t.id === explicit.tab.id : t.session === this.app.openId))
      : explicit?.tab;
    if (!workspace || !tab?.canHide) return;
    this.closing = closeKey(workspace, tab.id);

    const wasOpen = tab.session === this.app.openId;
    const seq = wasOpen && this.app.surface !== "flow" ? ++this.app.navSeq : this.app.navSeq;
    if (!(await this.app.navigation.choose({ op: "close_tab", workspace, chat: tab.id }))) return;
    this.app.closedTabs = [...this.app.closedTabs.filter((s) => s !== tab.session), tab.session];
    if (!wasOpen) return;

    let next: Tabs | null = null;
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      next = await Promise.race([
        this.app.api.tabs(workspace).then((tabs) => tabs.view),
        // A stalled strip read must release the close queue.
        new Promise<null>((resolve) => { timer = setTimeout(() => resolve(null), CLOSE_READ_TIMEOUT_MS); }),
      ]);
    } catch {
      // The landing shows.
    } finally {
      clearTimeout(timer);
    }
    this.finishTabClose(workspace, tab.session, seq, next);
  }

  private finishTabClose(workspace: string, session: string, seq: number, next: Tabs | null) {
    if (this.app.openId !== session || this.app.workspace !== workspace) return;
    const keepSurface = this.app.surface === "flow";
    if (seq !== this.app.navSeq && !keepSurface) return;
    if (next) this.app.tabs = next;
    if (next?.selectedChat) return this.app.navigation.openChat(next.selectedChat, undefined, { keepSurface });

    if (keepSurface) this.app.replacedBehindFlow ??= session;
    this.app.panes.leavePanes("");
    this.app.openId = null;
    this.app.notify();
  }
}
