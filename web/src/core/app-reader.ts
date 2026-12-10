

import { canBranch, type Usage } from "./composer";
import { chatExpandKey, resolveChatExpand, type ChatExpand } from "./nav";
import { FoldChoices, LIVE_THOUGHT, cut, isCliJoin, lines, mergeRows, sourceLocator, type Line } from "./transcript";
import { ApiError, hasLinkedHistory, type Row, type RowPage } from "./api";
import { TAIL, LRU_SIZE, type FullText, type Chat, type Find, type Reader, paneId } from "./app-types";
import type { App } from "./app";

const nextOlder = ({ page }: RowPage) => page.older_cursor ?? page.start_offset;

/** True when items were added to or removed from the start ahead of the first kept visible line (skipping pinned CLI joins). */
function shiftedStart(before: readonly Line[], after: readonly Line[]): boolean {
  const afterIndex = new Map(after.map((line, i) => [line.id, i]));
  for (let i = 0; i < before.length; i++) {
    if (isCliJoin(before[i].row)) continue;
    const next = afterIndex.get(before[i].id);
    if (next !== undefined) return next !== i;
  }
  return false;
}

/** Builds only the live rows that the server says to show. */
export function liveRows(text: string | null, thinking: string | null, hides: { hideText: boolean; hideThinking: boolean }): Row[] {
  const rows: Row[] = [];
  if (thinking && !hides.hideThinking) rows.push({ id: LIVE_THOUGHT, kind: "thought", text: thinking, order: [Number.MAX_SAFE_INTEGER, -2] });
  if (text && !hides.hideText) rows.push({ id: "live", kind: "assistant", text, order: [Number.MAX_SAFE_INTEGER, -1] });
  return rows;
}

export class AppReader {
  private findRequest: { chat: Chat; rows: Row[]; full: Map<string, FullText>; query: string; version: number; abort: AbortController } | null = null;

  constructor(private readonly app: App) {}

  /** Per-element chat expand defaults, resolved from `prefs.chatExpand` with legacy `chatDetail` fallback. */
  get chatExpand(): ChatExpand {
    return resolveChatExpand(this.app.draft.tree?.prefs);
  }

  build(chat: Chat) {
    const display = chat.liveDisplay ?? null;
    const text = chat.liveShown === 0 ? null : display === null ? chat.live?.slice(0, chat.liveShown) ?? null : chat.live;
    const live = liveRows(text, chat.liveThinking, chat);
    const row = live.find((row) => row.id === "live");
    if (row) {
      const body = chat.liveBody;
      const tree = body !== null && typeof body === "object" && "kind" in body
        && (body.kind === "tree" || (body.kind === "plain_from" && "shown_utf16" in body
          && typeof body.shown_utf16 === "number" && Number.isSafeInteger(body.shown_utf16)
          && body.shown_utf16 >= 0 && chat.liveShown < body.shown_utf16));
      row.display = display === null ? null : cut(display, chat.liveShown);
      row.body_mode = tree ? "tree" : "plain";
    }
    const rows = live.length || chat.queue.length ? [...chat.rows, ...live, ...chat.queue] : chat.rows;
    return lines(rows, { folds: chat.folds, opened: chat.opened, expand: this.chatExpand });
  }

  /** Stores `lines` in the chat's render cache under the current expand key. */
  private cacheBuilt(chat: Chat, builtLines: Line[], shift = false): NonNullable<Chat["built"]> {
    const built = { version: chat.version, detail: chatExpandKey(this.chatExpand), lines: builtLines, shift };
    chat.built = built;
    return built;
  }

  /** Returns cached lines when fresh, or rebuilds and caches them with `shift = false`. */
  built(chat: Chat): NonNullable<Chat["built"]> {
    const detail = chatExpandKey(this.chatExpand);
    if (chat.built?.version === chat.version && chat.built.detail === detail) return chat.built;
    // Any rebuild outside loadOlder updates lines in place rather than shifting the start.
    return this.cacheBuilt(chat, this.build(chat));
  }

  // ---- chats ----

  newChat(sessionId: string, agent = "chair"): Chat {
    const chat: Chat = {
      id: agent === "chair" ? sessionId : paneId(sessionId, agent),
      sessionId,
      agent,
      key: `${sessionId}:${agent}`,
      loaded: agent === "chair",
      rows: [],
      older: 0,
      end: 0,
      state: "loading",
      error: null,
      version: 0,
      loadingOlder: false,
      usage: null,
      queue: [],
      live: null,
      liveDisplay: null,
      liveBody: undefined,
      liveShown: 0,
      liveThinking: null,
      liveEnded: false,
      typed: [],
      ...this.freshReaderState(),
    };
    this.app.chats.set(chat.id, chat);
    // Later snapshots update it (applySnapshot).
    const queue = this.app.composing.chair(chat.id).queue;
    chat.queue = queue.map((q, i) => ({
      id: q.id,
      kind: "queued",
      text: q.text,
      detail: q.detail,
      order: [Number.MAX_SAFE_INTEGER, i], display: q.display, body_mode: q.body, images: q.images,
    }));
    return chat;
  }

  /** A child agent's chat. It holds no rows until its column shows. */
  childChat(sessionId: string, agent: string): Chat {
    return this.app.chats.get(paneId(sessionId, agent)) ?? this.newChat(sessionId, agent);
  }

  freshReaderState() {
    return {
      hideText: false,
      hideThinking: false,
      folds: new FoldChoices(),
      opened: new Map<string, boolean>(),
      full: new Map<string, FullText>(),
      built: null,
    };
  }

  async loadTail(chat: Chat) {
    const linked = chat.agent === "chair" && hasLinkedHistory(this.app.draft.snapshot, chat.sessionId);
    chat.linkedTail = linked;

    try {
      const page = await this.app.api.rows(chat.sessionId, chat.agent, TAIL);
      if (chat.linkedTail !== linked) return;
      chat.rows = mergeRows([], page.rows);
      chat.older = nextOlder(page);
      chat.end = page.page.end_offset;
      chat.usage = page.usage as Usage;
      chat.state = "ready";
      chat.error = null;
    } catch (err) {
      if (chat.linkedTail !== linked) return;
      chat.state = "error";
      chat.error = String(err);
    }

    chat.version++;
  }

  /** Marks the chat as recently rendered and drops chats past the LRU. */
  touch(sessionId: string) {
    this.app.lru = [sessionId, ...this.app.lru.filter((id) => id !== sessionId)];
    for (const old of this.app.lru.slice(LRU_SIZE)) this.app.chats.delete(old);
    this.app.lru = this.app.lru.slice(0, LRU_SIZE);
  }

  /** The transcript shows this chat and its last row is in the DOM. */
  transcriptPainted(sessionId: string): boolean {
    const el = document.querySelector<HTMLElement>('[data-testid="transcript"]');
    if (!el || el.dataset.chat !== sessionId || el.dataset.state !== "ready") return false;
    const last = this.app.state.chair.lines.length - 1;
    return last < 0 || el.querySelector(`[data-testid="row"][data-index="${last}"]`) !== null;
  }

  get open(): Chat | undefined {
    return this.app.draft.openId ? this.app.chats.get(this.app.draft.openId) : undefined;
  }

  /** The chat a reader call is for: `id`, else the open chair's. */
  chat(id?: string): Chat | undefined {
    return id === undefined ? this.open : this.app.chats.get(id);
  }

  /** Transcript calls for a child when `id` is set, or for the open chair. */
  reader(id?: string): Reader {
    let r = this.app.readers.get(id);
    if (!r) {
      r = {
        toggleLine: (line) => this.toggleLine(line, id),
        loadFull: (previewId, diff) => this.loadFull(previewId, id, diff),
        fullText: (previewId) => this.fullText(previewId, id),
        imageUrl: this.imageUrl,
        loadOlder: () => this.loadOlder(id),
        retryRows: () => this.retryRows(id),
        ...(id === undefined ? {
          canBranchFrom: (session) => canBranch(this.app.composing.chair(session)),
          branch: (row) => this.app.actions.branchFrom(row),
        } : {}),
        setFindQuery: (query) => this.setFindQuery(query),
        stepFind: (dir) => this.stepFind(dir),
        closeFind: () => this.closeFind(),
        reuse: (composerId, text) => this.app.composing.reuse(composerId, text),
        notes: this.app.notes,
      };
      this.app.readers.set(id, r);
    }
    return r;
  }

  /** A reader change: lines rebuild, and the list does not treat it as a prepend. */
  changed(chat: Chat) {
    chat.version++;
    if (chat.sessionId === this.app.draft.openId) this.app.notify();
  }

  /** Opens or closes a fold, a tool card, a thought, or a long system row. */
  toggleLine(line: Line, id?: string) {
    const chat = this.chat(id);
    if (!chat) return;
    if (line.row.kind === "fold") chat.folds.set(line.row, !line.open);
    else chat.opened.set(line.id, !line.open);
    this.changed(chat);
  }

  /** Fetches the full text behind a capped preview once and shows it; the LRU drops it. */
  async loadFull(previewId: string, id?: string, diff = false) {
    const chat = this.chat(id);
    if (!chat || (chat.full.has(previewId) && chat.full.get(previewId)!.state !== "error")) return;
    chat.full = new Map(chat.full).set(previewId, { state: "loading" });
    this.changed(chat);
    let next: FullText;
    try {
      const { text, patch } = await this.toolOutputOf(chat, previewId, diff);
      next = { state: "ready", text, lines: text.split("\n"), patch };
    } catch (err) {
      next = { state: "error", error: String(err) };
    }
    chat.full = new Map(chat.full).set(previewId, next);
    this.changed(chat);
  }

  /** One blob URL per pasted image for the page's life; a failed read is tried again next time.
   *  An arrow, so a row can pass it on unbound. */
  imageUrl = (path: string): Promise<string> => {
    let url = this.app.images.get(path);
    if (!url) {
      url = this.app.api.imageUrl(path);
      url.catch(() => this.app.images.delete(path));
      this.app.images.set(path, url);
    }
    return url;
  };

  /** The full text for Copy, without showing it. */
  async fullText(previewId: string, id?: string): Promise<string> {
    const chat = this.chat(id);
    const have = chat?.full.get(previewId);
    if (have?.state === "ready") return have.text;
    if (!chat) throw new Error("no chat open");
    return (await this.toolOutputOf(chat, previewId)).text;
  }

  private toolOutputOf(chat: Chat, previewId: string, layout?: boolean) {
    const source = sourceLocator(previewId);
    return this.app.api.toolOutput(source?.session ?? chat.sessionId, chat.agent, source?.local ?? previewId, layout);
  }

  async retryRows(id?: string) {
    const chat = this.chat(id);
    if (!chat || chat.state === "loading") return;
    chat.state = "loading";
    chat.error = null;
    this.app.notify();
    await this.loadTail(chat);
    this.app.streaming.syncSubscriptions();
    this.app.notify();
  }

  /** Pages older rows in above the current ones. */
  async loadOlder(id?: string) {
    const chat = this.chat(id);
    if (!chat || chat.state !== "ready" || chat.loadingOlder || !chat.older) return;

    const linked = chat.linkedTail;
    chat.loadingOlder = true;
    chat.error = null;
    this.app.notify();

    try {
      const page = await this.app.api.rows(chat.sessionId, chat.agent, TAIL, chat.older);
      if (chat.linkedTail !== linked) return;

      const before = this.built(chat).lines;
      chat.rows = mergeRows(chat.rows, page.rows, page.remove);
      chat.older = nextOlder(page);
      const after = this.build(chat);
      chat.version++;
      this.cacheBuilt(chat, after, shiftedStart(before, after));
    } catch (err) {
      if (chat.linkedTail === linked) chat.error = String(err);
    } finally {
      chat.loadingOlder = false;
      if (this.app.draft.openId === chat.sessionId) this.app.notify();
    }
  }

  // ---- find ----

  /** Match only the current loaded snapshot. Reader choices alone do not start another request. */
  refind(chat: Chat | undefined) {
    const f = this.app.find;
    const sig = `${chat?.id}:${chat?.version}:${f.open}:${f.query}`;
    if (sig === this.app.findVersion) return;
    this.app.findVersion = sig;
    if (!f.open || !chat || !f.query.trim()) {
      this.findRequest?.abort.abort();
      this.findRequest = null;
      this.app.find = { ...f, matches: [], index: -1, pending: false, error: null };
      return;
    }
    const previous = this.findRequest;
    if (previous && previous.chat === chat && previous.rows === chat.rows && previous.full === chat.full && previous.query === f.query) {
      previous.version = chat.version;
      return;
    }
    previous?.abort.abort();
    const request = { chat, rows: chat.rows, full: chat.full, query: f.query, version: chat.version, abort: new AbortController() };
    this.findRequest = request;
    this.app.find = { ...f, pending: true, error: null };
    const rows = new Map<string, Row>();
    const stack = [...request.rows];
    while (stack.length) {
      const row = stack.pop()!;
      rows.set(row.id, row);
      stack.push(...(row.steps ?? []));
    }
    const find = Object.fromEntries([...rows].map(([id, row]) => [id, row.find ?? []]));
    const full = Object.fromEntries([...request.full].flatMap(([id, entry]) => entry.state === "ready" ? [[id, entry.text]] : []));
    const current = () => this.findRequest === request && !request.abort.signal.aborted
      && this.app.find.open && this.app.find.query === request.query
      && (this.app.findId ?? this.app.draft.openId) === chat.id && this.app.chats.get(chat.id) === chat
      && chat.version === request.version && chat.rows === request.rows && chat.full === request.full;
    void this.app.api.findRows({ version: 1, query: request.query, rows: request.rows, find, full }, request.abort.signal).then((reply) => {
      if (!current()) return;
      if (reply.version !== 1) throw new Error("Unsupported search reply");
      const matches = reply.matches.map((m) => ({ ...m, fold: m.fold === null ? null : rows.get(m.fold) ?? null }));
      const f = this.app.find;
      const selected = f.matches[f.index];
      const kept = selected === undefined ? -1 : matches.findIndex((m) => m.id === selected.id && m.occurrence === selected.occurrence);
      this.app.find = { ...f, pending: false, error: null, matches, index: kept >= 0 ? kept : matches.length ? matches.length - 1 : -1 };
      if (kept < 0 && matches.length) this.reveal(chat, this.app.find);
      this.app.notify();
    }).catch((err: unknown) => {
      if (!current()) return;
      const error = err instanceof ApiError && err.status === 413 ? "Output too large to search" : "Search failed. " + String(err);
      this.app.find = { ...this.app.find, matches: [], index: -1, pending: false, error };
      this.app.notify();
    });
  }

  /** Opens the fold or card that holds the current match, and asks the list to scroll to it. */
  reveal(chat: Chat, f: Find) {
    const m = f.matches[f.index];
    if (!m) return;
    const expand = this.chatExpand;
    if (m.fold && !chat.folds.isOpen(m.fold, expand.toolGroups)) chat.folds.set(m.fold, true);
    chat.opened.set(m.id, true);
    chat.version++;
    this.built(chat);
    if (this.findRequest?.chat === chat) this.findRequest.version = chat.version;
    this.app.findVersion = `${chat.id}:${chat.version}:${f.open}:${f.query}`;
    this.app.find = { ...f, seq: f.seq + 1 };
  }

  /** ⌘F finds in the focused pane, else in the chat. */
  openFind() {
    const surface = document.activeElement?.closest<HTMLElement>("[data-find-surface]");
    if (surface) { surface.dispatchEvent(new Event("swarm:find")); return; }
    if (!this.open) return;
    this.app.findId = this.app.draft.strip.focused ? paneId(this.app.draft.openId!, this.app.draft.strip.focused) : null;
    this.app.find = { ...this.app.find, open: true, seq: this.app.find.seq + 1 };
    this.app.notify();
    requestAnimationFrame(() => document.querySelector<HTMLInputElement>('[data-testid="find-input"]')?.select());
  }

  closeFind() {
    if (!this.app.find.open) return;
    this.app.find = { ...this.app.find, open: false };
    this.app.notify();
  }

  setFindQuery(query: string) {
    this.app.find = { ...this.app.find, query, matches: [], index: -1 };
    this.app.notify();
  }

  /** Find starts at the newest match. Next (+1) goes to the older one, as up the chat; it wraps. */
  stepFind(dir: number) {
    const chat = this.app.chats.get(this.app.findId ?? this.app.draft.openId ?? "");
    const f = this.app.find;
    if (!chat) return;
    if (!f.open) return this.openFind();
    if (!f.matches.length) return;
    this.app.find = { ...f, index: (f.index - dir + f.matches.length) % f.matches.length };
    this.reveal(chat, this.app.find);
    this.app.notify();
  }
}
