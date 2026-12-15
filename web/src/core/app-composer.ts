import { SendUnconfirmed } from "./api";

import { agentInput, outgoing, submission, type AgentInput, type Answer, type Prompt } from "./composer";
import { recallOrder, recordSent, type HistoryEntry } from "./history";
import { hasPendingImage } from "./images";
import { editPicks, fileRows, toSend, validPicks, type CommandList, type SkillPick } from "./slash";
import {
  type Chat,
  type Input,
  type Composer,
  DRAFT_PREFIX,
  MOVED_DRAFT,
  PICKS_PREFIX,
  HISTORY_PREFIX,
  STASH_PREFIX,
  message,
  parsePaneId,
  readStore,
  writeStore,
} from "./app-types";
import type { App } from "./app";

type ActionResult = boolean | "unconfirmed";
type Draft = { text: string; picks: SkillPick[]; from?: string };
type MovedDraft = Draft & { from: string; mirrorBefore?: string | null };

export class AppComposer {
  private readonly unsavedDrafts = new Set<string>();
  private readonly draftSources = new Map<string, string>();
  private captionTimers = new Map<string, ReturnType<typeof setTimeout>>();

  constructor(private readonly app: App) {}

  composerView(chat: Chat): Composer {
    const agent = this.chair(chat.id);
    // pi's queue comes from its screen; Claude's is the queued rows at the end of its log.
    let queued = chat.queue.length;
    for (let i = chat.rows.length - 1; i >= 0 && chat.rows[i].kind === "queued"; i--) queued++;
    return {
      id: chat.id,
      agent,
      state: { ...this.input(chat.id) },
      queued,
      usage: chat.usage,
    };
  }

  // ---- composer ----

  /** The session and agent behind a chat id. Falls back to `parsePaneId` if a background switch evicted the pane chat. */
  target(id: string): { session: string; agent: string } {
    const chat = this.app.chats.get(id);
    if (chat) return { session: chat.sessionId, agent: chat.agent };
    return parsePaneId(id) ?? { session: id, agent: "chair" };
  }

  /** The chat's agent as the composer sees it, from the last snapshot: the chair, or a child. */
  chair(id: string): AgentInput {
    const { session, agent } = this.target(id);
    return agentInput(
      this.app.draft.snapshot?.sessions.find((s) => s.id === session),
      this.app.draft.snapshot?.agents[session],
      agent === "chair" ? null : agent,
    );
  }

  input(id: string): Input {
    let input = this.app.inputs.get(id);
    if (!input) {
      input = { busy: "idle", stopping: false, answering: null, alreadySent: false, banner: null, draftRev: 0 };
      this.app.inputs.set(id, input);
    }
    return input;
  }

  update(id: string, change: Partial<Input>) {
    this.app.inputs.set(id, { ...this.input(id), ...change });
    if (this.target(id).session === this.app.draft.openId || this.app.draft.surface === "flow") {
      this.app.notify();
    }
  }

  /** Each chat keeps its draft, also across a reload (ComposerDraftStore). */
  draft(sessionId: string): string {
    if (!this.app.drafts.has(sessionId)) this.cacheDraft(sessionId, this.storedDraft(sessionId));
    return this.app.drafts.get(sessionId) ?? "";
  }

  /** Pick ranges persist beside the draft text; old drafts need no migration. */
  draftPicks(sessionId: string): SkillPick[] {
    if (!this.app.picks.has(sessionId)) this.draft(sessionId);
    return this.app.picks.get(sessionId) ?? [];
  }

  private movedDraft(id: string): MovedDraft | undefined {
    try {
      const draft = JSON.parse(readStore(MOVED_DRAFT + id) ?? "null");
      if (typeof draft?.from === "string" && typeof draft.text === "string" && Array.isArray(draft.picks)) {
        const mirrorBefore = typeof draft.mirrorBefore === "string" || draft.mirrorBefore === null ? draft.mirrorBefore : undefined;
        return { from: draft.from, text: draft.text, picks: validPicks(draft.text, draft.picks), mirrorBefore };
      }
      return undefined;
    } catch { return undefined; }
  }

  private storedDraft(id: string): Draft {
    const text = readStore(DRAFT_PREFIX + id) ?? "";
    const moved = this.movedDraft(id);
    if (moved) {
      // Keep an interrupted mirror's result. After a complete write, an older tab can edit the mirror.
      const before = moved.mirrorBefore;
      if (typeof before === "string" && (text === before || text === moved.text)) return moved;
      if (before === undefined && readStore(DRAFT_PREFIX + moved.from)) return moved;
    }

    return { text, picks: this.storedPicks(id, text), from: moved?.from };
  }

  private cacheDraft(id: string, draft: Draft) {
    this.app.drafts.set(id, draft.text);
    this.app.picks.set(id, draft.picks);
    if (draft.from) this.draftSources.set(id, draft.from);
  }

  private storedPicks(sessionId: string, text: string): SkillPick[] {
    try {
      const stored = JSON.parse(readStore(PICKS_PREFIX + sessionId) ?? "[]");
      return validPicks(text, Array.isArray(stored) ? stored : []);
    } catch { return []; }
  }

  /** An edit can change which composer actions are enabled, or resolve an image upload marker. */
  editDraft(sessionId: string, text: string, picks?: readonly SkillPick[]) {
    const prev = this.draft(sessionId);
    const empty = prev === "";
    const pendingChanged = hasPendingImage(prev) !== hasPendingImage(text);
    this.setDraft(sessionId, text, picks);
    if (pendingChanged) this.update(sessionId, { draftRev: this.input(sessionId).draftRev + 1 });
    else if (empty !== (text === "")) this.app.notify();
  }

  /** Saves a draft without notifying listeners. */
  setDraft(sessionId: string, text: string, picks?: readonly SkillPick[]) {
    const next = picks ? validPicks(text, picks) : editPicks(this.draft(sessionId), text, this.draftPicks(sessionId));
    const from = this.draftSources.get(sessionId) ?? this.movedDraft(sessionId)?.from;
    return this.saveDraft(sessionId, { text, picks: next, from });
  }

  private saveDraft(id: string, draft: Draft): boolean {
    this.cacheDraft(id, draft);
    const textKey = DRAFT_PREFIX + id;
    const movedKey = MOVED_DRAFT + id;
    // Save the receipt before changing either legacy key. A null mirror records completion.
    const savedMove = !draft.from || writeStore(movedKey, JSON.stringify({ ...draft, mirrorBefore: readStore(textKey) ?? "" }));
    const savedText = savedMove && writeStore(textKey, draft.text);
    const savedPicks = savedText && writeStore(PICKS_PREFIX + id, draft.picks.length ? JSON.stringify(draft.picks) : "");
    const saved = savedPicks && (!draft.from || writeStore(movedKey, JSON.stringify({ ...draft, mirrorBefore: null })));

    if (saved) this.unsavedDrafts.delete(id);
    else this.unsavedDrafts.add(id);
    return saved;
  }

  continueDraft(from: string, to: string) {
    const read = (id: string): Draft => this.unsavedDrafts.has(id)
      ? { text: this.draft(id), picks: this.draftPicks(id), from: this.draftSources.get(id) }
      : this.storedDraft(id);
    const old = read(from);
    const next = read(to);

    if (old.text) {
      let moved = next;
      if (next.from !== from) {
        const prefix = old.text + (next.text ? "\n\n" : "");
        const picks = [...old.picks, ...next.picks.map((pick) => ({ ...pick, start: pick.start + prefix.length }))];
        moved = { from, text: prefix + next.text, picks };
      }

      if (this.saveDraft(to, moved)) this.setDraft(from, "", []);
      else this.app.notice("The browser could not save the moved draft. The original draft was not deleted.", true);
    } else if (this.app.drafts.has(to) && !this.unsavedDrafts.has(to)) {
      // Another tab can move the stored draft first; replace this tab's cached copy.
      this.cacheDraft(to, next);
    } else return;

    this.update(to, { draftRev: this.input(to).draftRev + 1 });
  }

  /** History is per workspace, so a new chat recalls the prompts of the workspace's other chats. */
  historyKey(sessionId: string): string {
    const session = this.target(sessionId).session;
    const info = this.app.draft.snapshot?.sessions.find((s) => s.id === session);
    return HISTORY_PREFIX + (info?.workspace || info?.cwd || session);
  }

  historyList(key: string): HistoryEntry[] {
    let list = this.app.histories.get(key);
    if (!list) {
      try {
        const stored = JSON.parse(readStore(key) ?? "[]");
        list = Array.isArray(stored) ? stored.filter((e) => typeof e?.text === "string" && typeof e?.session === "string") : [];
      } catch { list = []; }
      this.app.histories.set(key, list);
    }
    return list;
  }

  /** Sent prompts for Up, ⌘K and Reuse, newest first: this chat's, then the workspace's. */
  history(sessionId: string): string[] {
    return recallOrder(this.historyList(this.historyKey(sessionId)), sessionId);
  }

  recordHistory(sessionId: string, text: string) {
    const key = this.historyKey(sessionId);
    // Read the stored list again, so a send from another tab is kept.
    this.app.histories.delete(key);
    const list = recordSent(this.historyList(key), { text, session: sessionId, at: Date.now() });
    this.app.histories.set(key, list);
    writeStore(key, JSON.stringify(list));
  }

  /** The one draft that Esc or Reuse cleared, so the owner can take it back. */
  stashed(sessionId: string): string {
    let s = this.app.stashes.get(sessionId);
    if (s === undefined) this.app.stashes.set(sessionId, (s = readStore(STASH_PREFIX + sessionId) ?? ""));
    return s;
  }

  setStash(sessionId: string, text: string) {
    this.app.stashes.set(sessionId, text);
    writeStore(STASH_PREFIX + sessionId, text);
  }

  /** Puts a past prompt in the composer. A different draft goes to the stash, so nothing is lost. */
  reuse(sessionId: string, text: string) {
    const draft = this.draft(sessionId);
    if (draft.trim() && draft !== text) this.setStash(sessionId, draft);
    this.replaceDraft(sessionId, text);
  }

  private prependDraft(sessionId: string, text: string) {
    const typed = this.draft(sessionId);
    this.replaceDraft(sessionId, typed ? `${text}\n${typed}` : text);
  }

  replaceDraft(sessionId: string, text: string) {
    this.setDraft(sessionId, text);
    this.update(sessionId, { draftRev: this.input(sessionId).draftRev + 1 });
  }

  async act(sessionId: string, busy: Partial<Input>, idle: Partial<Input>, run: () => Promise<void>, retry: () => void): Promise<ActionResult> {
    this.update(sessionId, { ...busy, banner: null });
    try {
      await run();
      this.update(sessionId, idle);
      return true;
    } catch (err) {
      if ((busy.busy === "send" || busy.answering) && err instanceof SendUnconfirmed) {
        this.update(sessionId, idle);
        this.app.notice(err.message, true);
        return "unconfirmed";
      }

      this.update(sessionId, { ...idle, banner: { text: message(err), retry } });
      return false;
    }
  }

  /** Prepares a Pi skill draft if needed, checks for stale edits, rewrites unpicked text, and sends. */
  async sendPrepared(
    sessionId: string,
    text: string,
    provider: string | null,
    list: CommandList | null,
    picks: readonly SkillPick[],
    hooks: {
      onList: (next: CommandList | null) => void;
      onRewrite: (next: string) => void;
      beforeSend?: () => void;
    },
  ): Promise<ActionResult> {
    const out = await toSend(text, provider, list, () => this.menuCommands(sessionId), picks);

    if (out.list !== list) {
      hooks.onList(out.list);
      // The owner typed while pi listed its skills, so this send is stale.
      if (this.draft(sessionId) !== text) {
        this.app.notice("Not sent, because the draft changed while pi listed its skills. Send again.");
        return false;
      }
    }

    // Keep the picked draft through a failed send. App.send clears it only after success.
    if (out.text !== text && !picks.length) hooks.onRewrite(out.text);
    hooks.beforeSend?.();
    return this.send(sessionId, out.text, picks.length ? text : out.text);
  }

  /** Record only owner text. A skill rewrite can differ from the source draft. */
  async send(sessionId: string, text: string, draftText = text, owner = true): Promise<ActionResult> {
    const chair = this.chair(sessionId);
    const st = this.input(sessionId);
    const out = outgoing(text);
    // A send typed while Up and C-u presses run would be cut or garbled.
    if (!out || st.busy !== "idle" || chair.disabled) return false;

    const typed = submission(out);
    const chat = this.app.chats.get(sessionId);
    const ok = await this.act(
      sessionId,
      { busy: "send" },
      { busy: "idle" },
      () => this.app.api.action("/api/chat/send", { ...this.target(sessionId), text: typed }),
      () => void this.send(sessionId, text, draftText, owner),
    );
    if (ok !== true) return ok;

    if (chat) chat.typed = [...chat.typed, { text: typed }].slice(-TYPED_CAP);
    // The owner's words, before a pi skill moved to the front.
    if (owner) this.recordHistory(sessionId, outgoing(draftText) ?? out);
    if (this.draft(sessionId) === draftText) this.replaceDraft(sessionId, "");
    return true;
  }

  /** The `/` menu rows of the chat's agent, as its CLI lists them (`swarm commands`). */
  menuCommands(sessionId: string): Promise<CommandList> {
    return this.app.api.get<CommandList>("/api/chat/commands", this.target(sessionId));
  }

  /** The `@` menu rows: the files of the chat's folder (`/api/chat/files`). */
  async menuFiles(sessionId: string): Promise<CommandList> {
    const { files, note } = await this.app.api.get<{ files: string[]; note: string | null }>("/api/chat/files", this.target(sessionId));
    return fileRows(files, note);
  }

  /** ⌘. and Stop: interrupt the chair's turn. pi puts its queue back in its box on a stop, and
   *  the server empties it, so the texts typed before the stop go to the draft. */
  async interrupt(sessionId: string) {
    if (this.input(sessionId).stopping || this.chair(sessionId).unreachable) return;
    const typed = this.app.chats.get(sessionId)?.typed ?? [];
    const queued = this.app.chats.get(sessionId)?.queue.length ?? 0;
    const reply: { box?: string; held?: string | null } = {};
    await this.act(
      sessionId,
      { stopping: true },
      { stopping: false },
      async () => {
        Object.assign(reply, await this.app.api.post("/api/chat/interrupt", this.target(sessionId)));
      },
      () => void this.interrupt(sessionId),
    );
    if (reply.box === "cleared") this.restoreTyped(sessionId, typed, reply.held ?? "", queued);
  }

  /** Puts the text pi's box `held` before the draft and forgets the typed texts it held.
   *  pi takes the oldest queued message first, so the box holds the newest k typed texts in order.
   *  For each k, largest first, the texts must appear in the box as whole words; failing that,
   *  texts with no spaces (a long URL that the box wrapped) must make up the whole box once its
   *  spaces are removed. When the box held only those texts, they come back exact, line
   *  breaks and all; otherwise the box text comes back as pi drew it, for it also holds what the
   *  owner typed in pi. `queued` is how many messages pi's screen listed before the call. */
  private restoreTyped(sessionId: string, typed: readonly { text: string }[], held: string, queued: number) {
    if (!held.trim()) return;
    const { back, only } = heldTexts(typed, held, queued);
    const chat = this.app.chats.get(sessionId);
    if (chat) chat.typed = chat.typed.filter((t) => !back.includes(t));
    const text = only ? back.map((t) => t.text.trim()).join("\n") : held.trim();
    if (text) this.prependDraft(sessionId, text);
  }

  /** Picks choice `choice` (zero-based), sends typed text, or submits a structured answer batch. */
  async answer(sessionId: string, prompt: Prompt, answer: Answer) {
    if (this.input(sessionId).answering?.prompt === prompt.id) return;

    const choice = typeof answer === "number" ? answer : -1;
    const body =
      typeof answer === "number"
        ? { choice }
        : "answers" in answer
          ? { answers: answer.answers }
          : { text: answer.text };

    const ok = await this.act(
      sessionId,
      { answering: { prompt: prompt.id, choice } },
      {},
      () => this.app.api.action("/api/chat/answer", { ...this.target(sessionId), prompt_id: prompt.id, ...body }),
      () => void this.answer(sessionId, prompt, answer),
    );
    // Keep a possibly sent answer locked until the prompt goes away.
    if (ok === false) this.update(sessionId, { answering: null });
  }

  dismissBanner(sessionId: string) {
    this.update(sessionId, { banner: null });
  }

  /** ↑ on an empty draft: Claude's queued messages back into the draft. The server presses the
   *  CLI's own keys and confirms them from the log (ADR 0038, `/api/chat/pull-back`). */
  async pullBack(sessionId: string) {
    const chat = this.app.chats.get(sessionId);
    const st = this.input(sessionId);
    const chair = this.chair(sessionId);
    if (!chat || !chair.pullBack || chair.disabled || st.busy !== "idle") return;
    if (!chat.queue.length && !chat.rows.some((r) => r.kind === "queued")) return;
    // pi's reply holds no text, because its screen joins lines; the typed texts are exact.
    const typed = chat.typed;
    const queued = chat.queue.length;
    const result: { pulled: string | null; held?: string | null } = { pulled: null };
    await this.act(
      sessionId,
      { busy: "pull", alreadySent: false },
      { busy: "idle" },
      async () => {
        const done = await this.app.api.post<{ outcome: "pulled" | "alreadySent" | "unconfirmed"; text: string | null; held?: string | null }>("/api/chat/pull-back", this.target(sessionId));
        if (done.outcome === "unconfirmed") throw new Error("Could not confirm the pull-back. Check the agent's input box.");
        if (done.outcome === "pulled") Object.assign(result, { pulled: done.text ?? "", held: done.held });
      },
      () => void this.pullBack(sessionId),
    );
    if (result.pulled === null) {
      if (this.input(sessionId).banner) return;
      // Only the caption waits, so Send works again at once. A newer caption keeps its own timer.
      clearTimeout(this.captionTimers.get(sessionId));
      this.captionTimers.set(sessionId, setTimeout(() => {
        this.captionTimers.delete(sessionId);
        this.update(sessionId, { alreadySent: false });
      }, 2000));
      this.update(sessionId, { alreadySent: true });
      return;
    }
    if (chair.provider === "pi") return this.restoreTyped(sessionId, typed, result.held ?? "", queued);
    // Keep anything typed while the CLI let go of the text.
    this.prependDraft(sessionId, result.pulled);
  }
}

/** Typed texts kept per chat for a pi restore; older ones have long left pi's queue. */
const TYPED_CAP = 20;

/** The newest typed texts that pi's box `held` still shows, and whether the box held only them. */
function heldTexts(typed: readonly { text: string }[], held: string, queued: number): { back: { text: string }[]; only: boolean } {
  const words = (text: string) => text.trim().split(/\s+/).join(" ");
  const squash = (text: string) => text.replace(/\s+/g, "");
  const box = words(held);
  for (let k = typed.length; k > 0; k--) {
    const tail = typed.slice(-k);
    const joined = tail.map((t) => words(t.text)).join(" ");
    if (` ${box} `.includes(` ${joined} `)) return { back: tail, only: joined === box };
    if (tail.every((t) => !/\s/.test(t.text.trim())) && squash(joined) === squash(box)) return { back: tail, only: true };
  }
  // pi's box shows at most 30% of the terminal's rows and hides the rest above a `↑ N more` rule.
  // Its cursor ends the restored text, so a long box shows only the end of the queued texts.
  const tail = typed.slice(-Math.max(1, queued));
  const joined = squash(tail.map((t) => t.text).join(""));
  if (tail.length && squash(box) && joined.endsWith(squash(box))) return { back: tail, only: true };
  return { back: [], only: false };
}
