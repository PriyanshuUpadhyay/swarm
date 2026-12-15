import { describe, expect, it } from "vitest";
import { Api, type Agent, type FindSnapshot, type Row, type RowPage, type Session, type SubscribeKey } from "./api";
import { App } from "./app";
import { paneId } from "./app-types";
import { attachCommand, chatWidth, columns, columnWidth, MAX_SPLIT_CHATS, movePane, paneCells, paneStatus, saveSplit, splitShare } from "./panes";

const session = (extra: Partial<Session> = {}): Session => ({
  id: "chat",
  cwd: "/work/app",
  created_at: 0,
  chair_provider: "claude",
  adapter: "tmux",
  project: null,
  workspace: "/work/app",
  ...extra,
});
const agent = (id: string, extra: Partial<Agent> = {}): Agent => ({ id, role: "code.small", state: null, alive: true, pane: `%${id}`, provider: "claude", log: `/logs/${id}.jsonl`, ...extra });
const chair = agent("orchestrator", { role: "orchestrator" });

describe("linked chat reader", () => {
  it("clears the older-page spinner when a stale reply arrives after linkage", async () => {
    let reply!: (response: Response) => void;
    const response = new Promise<Response>((resolve) => { reply = resolve; });
    const app = new App(new Api("test", () => response));
    const chat = app.reading.newChat("leaf");
    app.draft.openId = chat.id;
    Object.assign(chat, { loaded: true, state: "ready", older: 12, linkedTail: false });
    const older = app.reading.loadOlder();
    expect(app.state.chair.loadingOlder).toBe(true);

    Object.assign(chat, { linkedTail: true, older: "leaf:12" });
    app.notify();
    reply(Response.json({ page: { start_offset: 0, end_offset: 12 }, rows: [], usage: null }));
    await older;
    expect(app.state.chair.loadingOlder).toBe(false);
  });
});

describe("pane cells", () => {
  it("reads one status per agent: no pane or not alive is ended, and no state is done", () => {
    for (const [fields, status] of [
      [{ alive: false, state: "working" }, "ended"],
      // `swarm close` clears the pane, and the listing then says nothing about alive.
      [{ pane: null, alive: null, state: "working" }, "ended"],
      [{}, "done"],
      [{ alive: null, state: "blocked" }, "blocked"],
      [{ state: "ended" }, "done"],
    ] as const) expect(paneStatus(agent("reviewer", fields))).toBe(status);
    // A done turn whose background task runs still works, and Stop stays off.
    const busy = agent("reviewer", { state: "done", background: 1 });
    expect([paneStatus(busy), paneCells(session(), [busy])[0].inTurn]).toEqual(["working", false]);
  });

  it("lists the children oldest first, then by id, without the chair", () => {
    const agents = [agent("writer", { created_at: 20 }), chair, agent("provider-chair-id"), agent("tester", { created_at: 10 }), agent("reviewer", { created_at: 10 })];
    const cells = paneCells(session({ chair_id: "provider-chair-id" }), agents);
    expect(cells.map((c) => c.id)).toEqual(["reviewer", "tester", "writer"]);
  });

  it("shows only children whose pane is alive", () => {
    const agents = [chair, agent("finished", { alive: false }), agent("closed", { pane: null, alive: null }), agent("live")];
    expect(paneCells(session(), agents).map((c) => [c.id, c.status])).toEqual([["live", "done"]]);
  });

  it("names the model, else the provider, and whether the hooks reported a log", () => {
    const [bare, named] = paneCells(session(), [agent("named", { model: "opus" }), agent("bare", { provider: "codex", log: null })]);
    expect([named.model, named.hasLog]).toEqual(["opus", true]);
    expect([bare.model, bare.hasLog]).toEqual(["codex", false]);
  });
});

describe("strip layout", () => {
  it("starts an odd count with one full-height pane and pairs the rest", () => {
    for (const [count, layout] of [[0, []], [1, [[0]]], [3, [[0], [1, 2]]], [4, [[0, 1], [2, 3]]]] as const) {
      expect(columns(count)).toEqual(layout);
    }
  });

  it("moves focus by place: the chat is left of the first column, and edges hold", () => {
    for (const [pane, count, arrow, next] of [
      [null, 3, "right", 0], [null, 3, "left", null], [null, 0, "right", null],
      [0, 3, "left", null], [0, 3, "right", 1], [1, 3, "down", 2],
      [2, 3, "down", 2], [2, 3, "up", 1], [2, 3, "right", 2],
      [2, 3, "left", 0], [1, 4, "right", 3],
    ] as const) expect(movePane(pane, count, arrow)).toBe(next);
  });

  it("reserves room for chat and columns by default and during a drag", () => {
    for (const [area, drag, reserved, width] of [
      [1180, null, 440, 740], [2000, null, 667, 1333], [1180, null, 880, 400],
      [1000, 800, undefined, 560], [1000, 100, undefined, 400], [700, 650, undefined, 400],
    ] as const) expect(chatWidth(area, drag, reserved)).toBe(width);
  });

  it("gives a column a third of the area, at least 440, and a drag up to 90%", () => {
    for (const [area, drag, width] of [[1800, undefined, 600], [900, undefined, 440], [1000, 2000, 900], [1000, 100, 440]] as const) {
      expect(columnWidth(area, drag)).toBe(width);
    }
  });

  it("keeps a split between 25% and 75%", () => {
    for (const [drag, share] of [[undefined, 0.5], [0.1, 0.25], [0.9, 0.75]] as const) expect(splitShare(drag)).toBe(share);
  });

  it("saves splits per chat, drops columns no longer shown, and resets one", () => {
    let widths = saveSplit({ column: 500 }, "chat-a", ["reviewer", "tester"], "reviewer", 0.3);
    widths = saveSplit(widths, "chat-b", ["reviewer"], "reviewer", 0.6);
    widths = saveSplit(widths, "chat-a", ["tester"], "tester", 0.4);
    expect(widths).toEqual({ column: 500, splits: { "chat-b": { reviewer: 0.6 }, "chat-a": { tester: 0.4 } } });
    expect(saveSplit(widths, "chat-a", ["tester"], "tester", null).splits).toEqual({ "chat-b": { reviewer: 0.6 } });
  });

  it("keeps the splits of the 50 chats saved last", () => {
    let widths = {};
    for (let i = 0; i <= MAX_SPLIT_CHATS; i++) widths = saveSplit(widths, `chat-${i}`, ["reviewer"], "reviewer", 0.3);
    const chats = Object.keys((widths as { splits: object }).splits);
    expect(chats).toHaveLength(MAX_SPLIT_CHATS);
    expect(chats[0]).toBe("chat-1");
  });

  it("quotes an agent id for the shell only when it needs it", () => {
    expect(attachCommand("wp-panes.1")).toBe("swarm attach wp-panes.1");
    expect(attachCommand("it's a test")).toBe(`swarm attach 'it'"'"'s a test'`);
  });
});

/** An App on a fake server with one chat and two children. It logs row requests, action POSTs and
 *  subscriptions. */
function harness(agents: Agent[] = [chair, agent("reviewer", { created_at: 1 }), agent("tester", { created_at: 2 })]) {
  const rowCalls: string[] = [];
  const posts: { path: string; body: Record<string, unknown> }[] = [];
  const subscriptions: string[][] = [];
  const row = (id: string, text: string): Row => ({ id, kind: "assistant", text, order: [1, 0] });
  const log = async (path: string, body: Record<string, unknown>) => void posts.push({ path, body });
  const api = {
    rows: async (_session: string, who: string): Promise<RowPage> => {
      rowCalls.push(who);
      return { page: { start_offset: 0, end_offset: 10 }, rows: [{ ...row(`${who}-first`, `${who} says hello`), find: [{ f: "text" }] }], usage: null };
    },
    // Fixed answers for the existing "hello" focus case; matching belongs to the server.
    findRows: async ({ rows }: FindSnapshot) => ({ version: 1, matches: [{ id: rows[0].id, fold: null, offset: rows[0].id === "chair-first" ? 11 : 14, occurrence: 0 }] }),
    action: log,
    // The child's Stop is the composer's interrupt, which posts and reads the reply.
    post: log,
    subscribe: async (_stream: string, keys: SubscribeKey[]) => void subscriptions.push(keys.map((k) => k.key).sort()),
  } as unknown as Api;
  const app = new App(api);
  app.streamId = "stream";
  const snapshot = (list = agents, s = session()) => {
    app.streaming.applySnapshot({ version: 1, sessions: [s], agents: { chat: list } });
    app.notify();
  };
  snapshot();
  const frame = (key: string, id: string, text: string) => {
    app.pending.set(key, [{ key, upsert: [row(id, text)], end_offset: 20 }]);
    app.streaming.flush();
  };
  return { app, rowCalls, posts, subscriptions, snapshot, frame };
}

const settle = () => new Promise((r) => setTimeout(r, 0));
const texts = (lines: { row: Row }[]) => lines.map((l) => l.row.text);

it("keeps an unconfirmed child answer locked across chat switches until the question goes away", async () => {
  const prompt = { id: "prompt-hash", question: "Run the tests?", choices: ["Yes", "No"] };
  const { app, snapshot } = harness([chair, agent("reviewer", { provider: "codex", state: "blocked", prompt })]);
  const attempts: (RequestInfo | URL)[] = [];
  const api = new Api("test", (path) => {
    attempts.push(path);
    return Promise.resolve(Response.json({ error: "Answer unconfirmed", sendUnconfirmed: true }, { status: 409 }));
  });
  app.api.action = api.action.bind(api);
  app.draft.snapshot?.sessions.push(session({ id: "other" }));
  app.navigation.openChat("chat");
  const id = paneId("chat", "reviewer");
  await app.composing.answer(id, prompt, 1);

  app.navigation.openChat("other");
  const unchanged = app.state.snapshot;
  if (!unchanged) throw new Error("Missing chat snapshot");
  app.streaming.applySnapshot(unchanged);
  app.navigation.openChat("chat");
  await app.composing.answer(id, prompt, 0);
  expect(attempts).toEqual(["/api/chat/answer"]);

  // A later question can have the same prompt id, even if the first disappeared while away.
  app.navigation.openChat("other");
  snapshot([chair, agent("reviewer")]);
  snapshot();
  app.navigation.openChat("chat");
  await app.composing.answer(id, prompt, 0);
  expect(attempts).toHaveLength(2);
});

describe("child columns", () => {
  it("ignores a retired worker's tail when the old response arrives last", async () => {
    let reply!: (response: Response) => void;
    const slow = new Promise<Response>((resolve) => { reply = resolve; });
    const tail = (end: number) => Response.json({ page: { start_offset: 0, end_offset: end }, rows: [], usage: null });
    let initial = true;
    const app = new App(new Api("test", async () => initial ? slow : tail(7)));
    const worker = app.reading.newChat("session", "worker");
    const old = app.reading.loadTail(worker);
    initial = false;
    await app.streaming.reset(worker.key);
    reply(tail(900));
    await old;
    expect(app.reading.childChat("session", "worker").end).toBe(7);
  });

  it("shows one cell per child and loads a column's rows only when it shows", async () => {
    const { app, rowCalls, subscriptions } = harness();
    app.navigation.openChat("chat");
    await settle();
    expect(app.state.strip.cells.map((c) => c.id)).toEqual(["reviewer", "tester"]);
    expect(rowCalls).toEqual(["chair"]);
    expect(app.state.strip.panes.get("reviewer")!.chatState).toBe("loading");

    app.panes.setPaneVisible("reviewer", true);
    await settle();
    expect(rowCalls).toEqual(["chair", "reviewer"]);
    expect(texts(app.state.strip.panes.get("reviewer")!.lines)).toEqual(["reviewer says hello"]);
    expect(subscriptions.at(-1)).toEqual(["chat:chair", "chat:reviewer"]);

    // A column that scrolls out of view stops following its log, and keeps its rows.
    app.panes.setPaneVisible("reviewer", false);
    expect(subscriptions.at(-1)).toEqual(["chat:chair"]);
    app.panes.setPaneVisible("reviewer", true);
    await settle();
    expect(rowCalls).toEqual(["chair", "reviewer"]);
    expect(subscriptions.at(-1)).toEqual(["chat:chair", "chat:reviewer"]);
  });

  it("puts a child's stream rows in its own column, not in the chat", async () => {
    const { app, frame } = harness();
    app.navigation.openChat("chat");
    app.panes.setPaneVisible("reviewer", true);
    await settle();
    frame("chat:reviewer", "review-note", "found one bug");
    expect(texts(app.state.strip.panes.get("reviewer")!.lines)).toEqual(["reviewer says hello", "found one bug"]);
    expect(texts(app.state.chair.lines)).toEqual(["chair says hello"]);
    // A frame for a column that is not loaded is dropped; it must not land in the chair's chat.
    frame("chat:tester", "test-note", "all green");
    expect(texts(app.state.chair.lines)).toEqual(["chair says hello"]);
  });

  it("waits for the hooks to report a child's log before it loads the column", async () => {
    const quiet = agent("reviewer", { log: null });
    const { app, rowCalls, snapshot } = harness([chair, quiet]);
    app.navigation.openChat("chat");
    app.panes.setPaneVisible("reviewer", true);
    await settle();
    expect(app.state.strip.panes.get("reviewer")!.chatState).toBe("none");
    expect(rowCalls).toEqual(["chair"]);
    snapshot([chair, agent("reviewer")]);
    await settle();
    expect(rowCalls).toEqual(["chair", "reviewer"]);
    expect(app.state.strip.panes.get("reviewer")!.chatState).toBe("ready");
  });

  it("types, answers and stops in the child, and closes it by its id", async () => {
    const question = { id: "prompt-hash", question: "Run the tests?", choices: ["Yes", "No"] };
    const { app, posts } = harness([chair, agent("reviewer", { state: "blocked", prompt: question }), agent("tester", { state: "working" })]);
    app.navigation.openChat("chat");
    await settle();
    const reviewer = app.state.strip.panes.get("reviewer")!.composer!;
    expect(reviewer.agent).toMatchObject({ who: "reviewer", prompt: question, disabled: "The agent is asking a question. Answer it above first." });
    await app.composing.answer(reviewer.id, question, 1);
    await app.composing.send(paneId("chat", "tester"), "check the parser");
    await app.panes.stopPane("tester");
    await app.panes.closePane("tester");
    expect(posts).toEqual([
      { path: "/api/chat/answer", body: { session: "chat", agent: "reviewer", prompt_id: "prompt-hash", choice: 1 } },
      { path: "/api/chat/send", body: { session: "chat", agent: "tester", text: "check the parser" } },
      { path: "/api/chat/interrupt", body: { session: "chat", agent: "tester" } },
      { path: "/api/agent/close", body: { session: "chat", agent: "tester" } },
    ]);
    expect(app.state.strip.panes.get("reviewer")!.composer!.state.answering).toEqual({ prompt: "prompt-hash", choice: 1 });
    // The chair's composer did not change.
    expect(app.state.chair.composer!.state.answering).toBeNull();
  });

  it("says why a blocked child cannot take input, also before its card is read", async () => {
    const { app } = harness([chair, agent("asking", { state: "blocked" })]);
    app.navigation.openChat("chat");
    await settle();
    const input = (id: string) => app.state.strip.panes.get(id)!.composer!.agent;
    expect(input("asking").disabled).toBe("The agent is asking a question. Answer it above first.");
  });
});

describe("a new chat", () => {
  it("waits for the chair's log, then loads it", async () => {
    const { app, rowCalls, snapshot } = harness();
    snapshot(undefined, session({ chair_log: null }));
    app.navigation.openChat("chat");
    await settle();
    expect(rowCalls).not.toContain("chair");
    expect(app.state.chair.chatState).toBe("none");
    snapshot(undefined, session({ chair_log: "/logs/chair.jsonl" }));
    await settle();
    expect(rowCalls).toContain("chair");
    expect(app.state.chair.chatState).toBe("ready");
  });
});

describe("pane focus and zoom", () => {
  it("moves focus from the chat to the panes and back, and bumps the reveal each time", async () => {
    const { app } = harness();
    app.navigation.openChat("chat");
    await settle();
    const before = app.state.strip.revealSeq;
    expect(app.panes.movePaneFocus("right")).toBe(true);
    expect(app.state.strip).toMatchObject({ focused: "reviewer", reveal: "reviewer", revealSeq: before + 1 });
    app.panes.movePaneFocus("down");
    expect(app.state.strip.focused).toBe("tester");
    expect(app.panes.movePaneFocus("left")).toBe(false);
    expect(app.state.strip).toMatchObject({ focused: null, reveal: null, revealSeq: before + 3 });
    // A click focuses a pane and does not scroll the strip.
    app.panes.paneFocused("tester");
    expect(app.state.strip).toMatchObject({ focused: "tester", reveal: null, revealSeq: before + 3 });
  });

  it("zooms the focused pane, follows only that pane, and unzooms on the same key", async () => {
    const { app, subscriptions } = harness();
    app.navigation.openChat("chat");
    app.panes.setPaneVisible("reviewer", true);
    app.panes.setPaneVisible("tester", true);
    await settle();
    app.panes.toggleZoom();
    expect(app.state.strip.zoomed).toBeNull();
    app.panes.focusPane("tester");
    app.panes.toggleZoom();
    expect(app.state.strip).toMatchObject({ zoomed: "tester", focused: "tester" });
    expect(subscriptions.at(-1)).toEqual(["chat:chair", "chat:tester"]);
    app.panes.toggleZoom();
    expect(app.state.strip.zoomed).toBeNull();
    expect(subscriptions.at(-1)).toEqual(["chat:chair", "chat:reviewer", "chat:tester"]);
  });

  it("finds in the focused pane, and in the chat when no pane has focus", async () => {
    const { app } = harness();
    const g = globalThis as unknown as { requestAnimationFrame?: unknown; document?: unknown };
    g.requestAnimationFrame = () => 0;
    g.document = { querySelector: () => null };
    try {
      app.navigation.openChat("chat");
      app.panes.setPaneVisible("reviewer", true);
      await settle();
      app.panes.paneFocused("reviewer");
      app.reading.openFind();
      app.reading.setFindQuery("hello");
      await settle();
      const pane = app.state.strip.panes.get("reviewer")!;
      expect(pane.find.matches.map((m) => m.id)).toEqual(["reviewer-first"]);
      expect(app.state.chair.find.open).toBe(false);
      app.panes.paneFocused(null);
      app.reading.openFind();
      await settle();
      expect(app.state.chair.find.matches.map((m) => m.id)).toEqual(["chair-first"]);
      expect(app.state.strip.panes.get("reviewer")!.find.open).toBe(false);
    } finally {
      delete g.requestAnimationFrame;
      delete g.document;
    }
  });

  it("frees a chat's columns when another chat opens", async () => {
    const { app, subscriptions } = harness();
    app.navigation.openChat("chat");
    app.panes.setPaneVisible("reviewer", true);
    await settle();
    app.panes.focusPane("reviewer");
    app.draft.snapshot?.sessions.push(session({ id: "other" }));
    app.navigation.openChat("other");
    await settle();
    expect(app.state.strip).toMatchObject({ cells: [], focused: null });
    expect(subscriptions.at(-1)).toEqual(["chat:chair", "other:chair"]);
  });
});
