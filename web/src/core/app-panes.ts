

import { movePane, paneCells, type Direction, type PaneCell } from "./panes";


import { type Chat, type Pane, paneId, NO_FIND, NO_PANE, NO_CELLS } from "./app-types";
import type { App } from "./app";
import { hasLinkedHistory } from "./api";
import { canPullQueued } from "./composer";
import { chatExpandKey } from "./nav";
import { LIVE_THOUGHT, type Line } from "./transcript";

function workLabel(lines: readonly Line[]): string {
  let thinking = false;
  for (let i = lines.length - 1; i >= 0; i--) {
    const { row } = lines[i];
    if (row.turn === "ends" || row.kind === "user") break;
    if (row.fold?.is_running && row.fold.latest_title) return row.fold.latest_title;
    if (row.tool?.state === "waiting" && row.tool.header_title) return row.tool.header_title;
    if (row.id === LIVE_THOUGHT) thinking = true;
  }
  return thinking ? "Thinking" : "Working";
}

export class AppPanes {
  constructor(private readonly app: App) {}

  refresh() {
    const app = this.app;
    const chat = app.reading.open;
    const cells = this.cells();
    const { openId, strip } = app.draft;
    const has = (id: string | null) => cells.some((c) => c.id === id) ? id : null;
    if (app.findId && !cells.some((c) => openId && paneId(openId, c.id) === app.findId)) app.findId = null;
    app.reading.refind(app.chats.get(app.findId ?? openId ?? ""));
    app.draft.chair = chat ? this.paneView(chat, this.chairHasLog(chat.sessionId)) : NO_PANE;
    app.draft.strip = {
      ...strip, cells, focused: has(strip.focused), zoomed: has(strip.zoomed), reveal: has(strip.reveal),
      panes: new Map(openId ? cells.map((c) => [c.id, this.paneView(app.reading.childChat(openId, c.id), c.hasLog)]) : []),
    };
  }

  paneView(chat: Chat, hasLog = true): Pane {
    const finds = chat.id === (this.app.findId ?? this.app.draft.openId);
    const find = finds ? this.app.find : NO_FIND;
    const detail = chatExpandKey(this.app.reading.chatExpand);
    const draftEmpty = this.app.composing.draft(chat.id) === "";

    if (chat.built?.version !== chat.version || chat.built.detail !== detail) {
      // Rebuilding only for expand defaults updates lines in place rather than prepending.
      const shift = chat.built?.version !== chat.version && chat.shift;
      chat.built = { version: chat.version, detail, lines: this.app.reading.build(chat), shift };
    }

    const composer = this.app.composing.composerView(chat);
    if (composer.agent.running) composer.workLabel = workLabel(chat.built.lines);
    const main = this.app.chats.get(chat.sessionId);

    return {
      id: chat.id,
      // A child's column loads when it first shows; with no log yet it has nothing to load.
      chatState: chat.loaded ? chat.state : hasLog ? "loading" : "none",
      chatError: chat.error,
      lines: chat.built.lines,
      hasOlder: !!chat.older,
      loadingOlder: chat.loadingOlder,
      shift: chat.built.shift,
      full: chat.full,
      find,
      composer,
      canPullBack: canPullQueued(composer.agent, composer.queued, draftEmpty),
      noteComposer: chat.agent === "chair" ? composer : main ? this.app.composing.composerView(main) : null,
    };
  }

  /** The open chat's child agents, in strip order. */
  cells(): PaneCell[] {
    const id = this.app.draft.openId;
    if (!id) return NO_CELLS;
    const { snapshot } = this.app.draft;
    if (snapshot === this.app.state.snapshot && id === this.app.state.openId) return this.app.state.strip.cells;
    return paneCells(snapshot?.sessions.find((s) => s.id === id), snapshot?.agents[id]);
  }

  // ---- agent panes ----

  /** Leaving a chat frees its child columns, so they stop reading (AgentPaneStore.stop). */
  leavePanes(next: string) {
    for (const chat of [...this.app.chats.values()])
      if (chat.agent !== "chair" && chat.sessionId !== next) {
        this.app.chats.delete(chat.id);
        this.app.inputs.delete(chat.id);
        this.app.readers.delete(chat.id);
        this.app.pending.delete(chat.key);
      }
    this.app.visible.clear();
    this.app.findId = null;
    this.app.draft.strip = { ...this.app.draft.strip, focused: null, zoomed: null, reveal: null, revealSeq: this.app.draft.strip.revealSeq };
  }

  /** A new chat's CLI writes its log on the first turn; until then the rows route has nothing. */
  chairHasLog(sessionId: string): boolean {
    const log = this.app.draft.snapshot?.sessions.find((s) => s.id === sessionId)?.chair_log;
    return log !== null && log !== "";
  }

  /** A linked chair can show earlier rows before its own log exists. */
  loadChair(chat: Chat) {
    const linked = hasLinkedHistory(this.app.draft.snapshot, chat.sessionId);
    const justLinked = linked && chat.linkedTail === false;
    if ((chat.loaded && !justLinked) || (!linked && !this.chairHasLog(chat.sessionId))) return;
    chat.loaded = true;
    if (justLinked) chat.older = 0; // A numeric cursor from the old log is no longer valid.
    void this.app.reading.loadTail(chat).then(() => {
      this.app.streaming.syncSubscriptions();
      if (this.app.draft.openId === chat.sessionId) this.app.notify();
    });
  }

  /** Loads a child's chat once its hooks have reported a log. */
  loadPane(id: string) {
    const chat = this.app.chats.get(id);
    if (!chat || chat.loaded || !this.cells().find((c) => c.id === chat.agent)?.hasLog) return;
    chat.loaded = true;
    void this.app.reading.loadTail(chat).then(() => {
      this.app.streaming.syncSubscriptions();
      if (this.app.draft.openId === chat.sessionId) this.app.notify();
    });
  }

  /** A column scrolled into or out of view. Only a column on screen follows its log. */
  setPaneVisible(agent: string, visible: boolean) {
    if (!this.app.draft.openId) return;
    const id = paneId(this.app.draft.openId, agent);
    if (visible === this.app.visible.has(id)) return;
    if (visible) {
      this.app.visible.add(id);
      this.loadPane(id);
    } else this.app.visible.delete(id);
    this.app.streaming.syncSubscriptions();
  }

  /** A key or "Show column" moved focus to this pane: the strip scrolls to it and its composer takes the keyboard. */
  focusPane(agent: string) {
    this.app.draft.strip = { ...this.app.draft.strip, focused: agent, zoomed: this.app.draft.strip.zoomed ? agent : null, reveal: agent, revealSeq: this.app.draft.strip.revealSeq + 1 };
    this.app.streaming.syncSubscriptions();
    this.app.notify();
  }

  /** A click or a focus inside a pane, or on the chat page (null). The strip does not scroll. */
  paneFocused(agent: string | null) {
    if (this.app.draft.strip.focused === agent) return;
    this.app.draft.strip = { ...this.app.draft.strip, focused: agent };
    this.app.notify();
  }

  /** The strip shows the chat page again, unzoomed, as when focus moves to it. */
  revealChat() {
    const zoomed = this.app.draft.strip.zoomed !== null;
    this.app.draft.strip = { ...this.app.draft.strip, focused: null, zoomed: null, reveal: null, revealSeq: this.app.draft.strip.revealSeq + 1 };
    if (zoomed) this.app.streaming.syncSubscriptions();
    this.app.notify();
  }

  /** ⌥⌘ arrows. Returns false when focus lands on the chat page. */
  movePaneFocus(direction: Direction): boolean {
    const cells = this.cells();
    const from = cells.findIndex((c) => c.id === this.app.draft.strip.focused);
    const to = movePane(from < 0 ? null : from, cells.length, direction);
    if (to === null) {
      this.revealChat();
      return false;
    }
    this.focusPane(cells[to].id);
    return true;
  }

  /** ⇧⌘↩ and the header button: zooms `agent` (by default the focused pane), or returns the zoomed pane to the strip. */
  toggleZoom(agent?: string) {
    const id = agent ?? this.app.draft.strip.zoomed ?? this.app.draft.strip.focused;
    if (!id || !this.app.draft.openId) return;
    this.app.draft.strip = { ...this.app.draft.strip, zoomed: this.app.draft.strip.zoomed === id ? null : id, focused: id };
    this.loadPane(paneId(this.app.draft.openId, id));
    this.app.streaming.syncSubscriptions();
    this.app.notify();
  }

  /** The header's Stop: the composer's Stop for that child, so a pi child's queue goes to its draft.
   *  A failure shows in the child's composer banner. */
  stopPane(agent: string): Promise<void> {
    return this.app.composing.interrupt(paneId(this.app.draft.openId!, agent));
  }

  /** The header's Close agent: ends the child's pane. A failure throws the server's text. */
  closePane(agent: string): Promise<void> {
    return this.app.api.action("/api/agent/close", { session: this.app.draft.openId, agent });
  }
}
