import { decodeRow, hasLinkedHistory, sleep, snapshotReceivedAt, type Display, type Row, type WireRowFrame, type Snapshot, type SubscribeKey } from "./api";
import type { Usage } from "./composer";
import { readSse, type SseEvent } from "./sse";
import { mergeRows, units } from "./transcript";
import { MAX_KEYS, type Chat, paneId, parsePaneId } from "./app-types";
import type { App } from "./app";

/** How often live text types out, and in how many steps it catches up with the screen. */
const TYPE_MS = 30;
const TYPE_STEPS = 8;

const shown = (chat: Chat): string => {
  const display = chat.liveDisplay ?? null;
  return display === null ? chat.live ?? "" : units(display);
};

export class AppStream {
  private typing: ReturnType<typeof setInterval> | null = null;

  constructor(private readonly app: App) {}

  applySnapshot(snap: Snapshot) {
    const previous = this.app.draft.snapshot;
    this.app.draft.snapshot = snap;
    this.app.snapshotReceivedAt = snapshotReceivedAt(snap) ?? performance.now();


    if (hasLinkedHistory(snap)) {
      const known = new Set(previous?.sessions.filter((session) => session.continuation_of).map((session) => session.id));
      // A reconnect can discover several links at once. Move oldest first so notes and text
      // reach the active leaf without changing the stored chat-link order.
      const links = snap.sessions.flatMap<[string, string]>(({ id, continuation_of: from }) =>
        from && !known.has(id) ? [[from, id]] : [],
      ).sort((a, b) => a[1].localeCompare(b[1]));

      for (const [from, to] of links) this.app.composing.continueDraft(from, to);
      this.app.notes.continueNotes(links);
    }

    // Hidden columns have no subscription and miss a replacement's reset frame.
    if (previous) {
      for (const chat of this.app.chats.values()) {
        if (chat.agent === "chair") continue;
        const pane = (snapshot: Snapshot) => Object.hasOwn(snapshot.agents, chat.sessionId)
          ? snapshot.agents[chat.sessionId].find((a) => a.id === chat.agent)?.pane
          : undefined;
        if (pane(snap) && pane(previous) !== pane(snap)) {
          this.app.pending.delete(chat.key);
          this.app.readers.delete(chat.id);
          this.app.reading.newChat(chat.sessionId, chat.agent);
          this.app.sentKeys = "";
        }
      }
    }

    this.app.life?.reconcileRunPicks(snap);
    // A card stays busy until its question goes; the same question shown again is a new ask.
    for (const [id, input] of this.app.inputs) {
      if (!input.answering || this.app.composing.chair(id).prompt?.id === input.answering.prompt) continue;
      if (!this.app.chats.has(id) && parsePaneId(id)) this.app.inputs.delete(id);
      else input.answering = null;
    }

    for (const chat of this.app.chats.values()) {
      if (chat.agent === "chair" && chat.linkedTail === false && hasLinkedHistory(snap, chat.sessionId))
        this.app.panes.loadChair(chat);
      const items = this.app.composing.chair(chat.id).queue;
      const queue = items.map<Row>((q, i) => ({
        id: q.id,
        kind: "queued",
        text: q.text,
        detail: q.detail,
        order: [Number.MAX_SAFE_INTEGER, i], display: q.display, body_mode: q.body, images: q.images,
      }));
      const previous = chat.queue;
      // A shorter queue can shift messages into the positions of ones that left.
      const growsOrStays = queue.length >= previous.length;
      queue.forEach((row, i) => {
        const old = previous[i];
        if (growsOrStays && old && old.id === row.id && old.text === row.text && old.detail === row.detail
          && JSON.stringify(row.images ?? []) === JSON.stringify(old.images ?? [])
          && JSON.stringify(row.display ?? null) === JSON.stringify(old.display ?? null)
          && (row.body_mode ?? null) === (old.body_mode ?? null)) {
          queue[i] = old;
        }
      });

      if (queue.length === previous.length && queue.every((row, i) => row === previous[i])) continue;
      chat.queue = queue;
      chat.version++;
    }
    // A chair's and a child's log can show up after the chat opens.
    if (this.app.reading.open) this.app.panes.loadChair(this.app.reading.open);
    // A linked chat already has a reader when the leaf's native log first becomes available.
    if (hasLinkedHistory(snap)) this.syncSubscriptions();
    for (const id of this.app.visible) this.app.panes.loadPane(id);
  }

  // ---- stream ----

  async connect(signal: AbortSignal) {
    while (!signal.aborted) {
      try {
        await readSse(this.app.api.fetch, "/api/stream", this.app.api.headers(), (e) => this.onSse(e), signal);
      } catch {
        // Reconnect below.
      }
      this.app.streamId = null;
      this.app.sentKeys = "";
      if (!signal.aborted) {
        this.app.draft.reconnecting = true;
        this.app.notify();
        await sleep(1000);
      }
    }
  }

  onSse(e: SseEvent) {
    let data: Record<string, unknown>;
    try {
      data = JSON.parse(e.data);
    } catch {
      return;
    }
    if (!data || typeof data !== "object" || Array.isArray(data)) return;
    switch (e.event) {
      case "hello":
        if (typeof data.stream !== "string" || typeof data.build !== "string") return;
        this.app.draft.lastStreamUpdate = Date.now();
        this.app.draft.reconnecting = false;
        // A frame sent while the stream was down is lost, so live text could be stale.
        for (const chat of this.app.chats.values()) {
          chat.liveBody = undefined;
          if (chat.live === null && chat.liveThinking === null) continue;
          [chat.live, chat.liveDisplay, chat.liveThinking] = [null, null, null];
          chat.version++;
        }
        this.app.notify();
        if (this.app.serverBuild !== null && data.build !== this.app.serverBuild) return location.reload();
        this.app.serverBuild = String(data.build);
        this.app.streamId = String(data.stream);
        this.syncSubscriptions();
        void this.app.navigation.refreshSnapshot();
        // Fire-and-forget is safe: recheck keeps its own errors.
        void this.app.newChat.recheck();
        break;
      case "snapshot":
        if (typeof data.version === "number") this.app.draft.lastStreamUpdate = Date.now();
        if (data.version !== this.app.draft.snapshot?.version) void this.app.navigation.refreshSnapshot();
        break;
      case "rows": {
        const wire = data as unknown as WireRowFrame;
        const frame = { ...wire, upsert: wire.upsert?.map(decodeRow) };
        if (typeof frame.key === "string" && Number.isSafeInteger(frame.end_offset)) this.app.draft.lastStreamUpdate = Date.now();
        const slot = this.app.pending.get(frame.key);
        if (slot) slot.push(frame);
        else this.app.pending.set(frame.key, [frame]);
        this.app.frame ||= requestAnimationFrame(() => this.flush());
        break;
      }
      case "live": {
        if (typeof data.key === "string") this.app.draft.lastStreamUpdate = Date.now();
        // Each new watcher sends its first read, often a null that changes nothing. A redraw then
        // would follow the end before a reader's scroll up registers.
        const slot = this.app.pending.get(String(data.key));
        if (slot) slot.push({ live: data });
        else this.applyLive(data);
        break;
      }
      case "reset":
        if (typeof data.key === "string") this.app.draft.lastStreamUpdate = Date.now();
        void this.reset(String(data.key));
        break;
      case "reload":
        location.reload();
        break;
      case "show":
        // Fire-and-forget is safe: show awaits only refreshSnapshot, which keeps its own errors.
        if (typeof data.session === "string") void this.show(data.session);
        break;
      case "setup":
        // Fire-and-forget is safe: onFrame never rejects.
        void this.app.newChat.onFrame("setup", data);
        break;
      case "handoff":
        this.app.life.onHandoff(data);
        break;
      case "chat-start":
        // Fire-and-forget is safe: onFrame never rejects, and a failed open or send shows a notice.
        void this.app.newChat.onFrame("chat-start", data);
        break;
    }
  }

  private applyLive(data: Record<string, unknown>) {
    const chat = this.byKey(String(data.key));
    if (!chat) return;
    const text = typeof data.text === "string" ? data.text : null;
    const display = data.display !== null && typeof data.display === "object" ? data.display as Display : null;
    const thinking = typeof data.thinking === "string" ? data.thinking : null;
    const hideText = data.hide_text === true;
    const hideThinking = data.hide_thinking === true;
    const hidesChanged = chat.hideText !== hideText || chat.hideThinking !== hideThinking;
    [chat.hideText, chat.hideThinking] = [hideText, hideThinking];
    const ended = data.ended === true;
    if (text === chat.live && thinking === chat.liveThinking && !chat.liveEnded && !ended) {
      if (hidesChanged) this.app.reading.changed(chat);
      return;
    }
    chat.liveBody = data.live_body;
    if (ended) {
      [chat.live, chat.liveDisplay, chat.liveThinking, chat.liveEnded] = [text, display, thinking, true];
      chat.liveShown = shown(chat).length;
    } else {
      const before = shown(chat).slice(0, chat.liveShown);
      const next = display === null ? text ?? "" : units(display);
      let same = 0;
      while (same < before.length && before[same] === next[same]) same++;
      // Only text past what shows types out. A change inside it, such as a digit or a table
      // that aligns again, shows at once; a text with nothing in common is a new block.
      const from = same === 0 ? 0 : Math.max(same, chat.liveShown);
      [chat.live, chat.liveDisplay, chat.liveShown, chat.liveThinking, chat.liveEnded] = [text, display, Math.min(next.length, from), thinking, false];
      if (text !== null && chat.liveShown < next.length) this.typeLive();
    }
    this.app.reading.changed(chat);
  }

  /** Shows more of each chat's live text every `TYPE_MS` until all of it shows. */
  private typeLive() {
    this.typing ??= setInterval(() => {
      let left = false;
      for (const chat of this.app.chats.values()) {
        const length = shown(chat).length;
        if (chat.liveShown >= length) continue;
        chat.liveShown += Math.max(1, Math.ceil((length - chat.liveShown) / TYPE_STEPS));
        left ||= chat.liveShown < length;
        this.app.reading.changed(chat);
      }
      if (!left && this.typing !== null) {
        clearInterval(this.typing);
        this.typing = null;
      }
    }, TYPE_MS);
  }

  /** ADR 0102: a notice click opens its chat. A chat newer than the snapshot is read first. */
  async show(session: string) {
    if (!this.app.chatIds().includes(session)) await this.app.navigation.refreshSnapshot();
    if (this.app.chatIds().includes(session)) this.app.navigation.openChat(session);
  }

  /** Applies all buffered row frames once per animation frame. Only the open chat renders. */
  flush() {
    this.app.frame = 0;
    let render = false;
    for (const [key, frames] of this.app.pending) {
      const chat = this.byKey(key);
      if (!chat || chat.state !== "ready") continue;
      const before = chat.rows;
      for (const f of frames) {
        if ("live" in f) {
          this.applyLive(f.live);
          continue;
        }





        chat.rows = mergeRows(chat.rows, f.upsert, f.remove);
        chat.end = Math.max(chat.end, Number(f.end_offset));
        // Absent usage leaves the shown value; null clears it.
        if (f.usage !== undefined) {
          chat.usage = f.usage as Usage;
          if (chat.sessionId === this.app.draft.openId) render = true;
        }
      }
      if (chat.rows !== before) {
        chat.version++;
        if (chat.sessionId === this.app.draft.openId) render = true;
      }
    }
    this.app.pending.clear();
    if (render) this.app.notify();
  }

  /** The chat of a stream key. A child's key is its chat id; the chair's ends in `:chair`. */
  byKey(key: string): Chat | undefined {
    return this.app.chats.get(key) ?? (key.endsWith(":chair") ? this.app.chats.get(key.slice(0, -6)) : undefined);
  }

  async reset(key: string) {
    this.app.pending.delete(key);
    let chat = this.byKey(key);
    if (!chat) return;
    if (chat.agent === "chair") {
      Object.assign(chat, this.app.reading.freshReaderState());
    } else {
      // Requests for the retired worker can still finish. Leave their old Chat detached.
      this.app.readers.delete(chat.id);
      chat = this.app.reading.newChat(chat.sessionId, chat.agent);
      chat.loaded = true;
    }
    await this.app.reading.loadTail(chat);
    if (this.byKey(key) !== chat) return;
    // A replacement may not have written its first log yet. Retry when a snapshot has it.
    if (chat.agent !== "chair" && chat.state === "error") chat.loaded = false;
    this.app.sentKeys = "";
    this.syncSubscriptions();
    if (chat.sessionId === this.app.draft.openId) this.app.notify();
  }

  /** Sends the full key set when it changes. */
  syncSubscriptions() {
    if (!this.app.streamId) return;
    // A zoomed pane covers the strip, so only it follows its log.
    const panes = this.app.draft.strip.zoomed && this.app.draft.openId ? [paneId(this.app.draft.openId, this.app.draft.strip.zoomed)] : this.app.visible;
    const keys: SubscribeKey[] = [];
    for (const id of [...this.app.lru, ...panes]) {
      const chat = this.app.chats.get(id);
      const awaitingLog = chat?.agent === "chair" && hasLinkedHistory(this.app.draft.snapshot, chat.sessionId) && !this.app.panes.chairHasLog(chat.sessionId);
      if (chat?.state === "ready" && !awaitingLog) keys.push({ key: chat.key, from: chat.end });
      if (keys.length === MAX_KEYS) break;
    }
    const sig = keys.map((k) => k.key).sort().join(",");
    if (sig === this.app.sentKeys) return;
    this.app.sentKeys = sig;
    this.app.api.subscribe(this.app.streamId, keys).catch(() => (this.app.sentKeys = ""));
  }
}
