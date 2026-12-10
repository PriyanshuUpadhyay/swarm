import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Api, type Row, type Snapshot } from "./api";
import { App } from "./app";
import { stubBrowser } from "./browser-stubs";
import { chair, openChat, session } from "./chat-fixtures";
import type { QueuedMessage } from "./composer";
import { tree } from "./nav-fixtures";

type OlderReply = { rows: Row[]; remove?: string[] };

function readyChat(initial: Row[], nextPage: () => OlderReply) {
  const api = new Api("token", () => {
    const page = nextPage();
    return Promise.resolve(
      Response.json({
        page: { start_offset: 0, end_offset: 20 },
        rows: page.rows.map(({ kind, ...rest }) => ({ ...rest, body: { kind } })),
        remove: page.remove,
        usage: null,
      }),
    );
  });

  const app = new App(api);
  const chat = openChat(app, { rows: initial });
  app.notify();
  return { app, chat };
}

async function prependedChat() {
  const { app, chat } = readyChat(
    [{ id: "later", kind: "assistant", text: "second", order: [2, 0] }],
    () => ({ rows: [{ id: "older", kind: "assistant", text: "first", order: [0, 0] }] }),
  );
  await app.reading.loadOlder();
  return { app, chat };
}

function queueSnapshot(queue: QueuedMessage[]): Snapshot {
  return {
    version: 1,
    sessions: [session({ chair_log: "/tmp/log" })],
    agents: { chat: [chair({ state: "working", provider: "agy", queue })] },
  };
}

beforeEach(stubBrowser);
afterEach(() => vi.unstubAllGlobals());

describe("transcript shift flag", () => {
  it("sets shift when loadOlder prepends visible lines", async () => {
    const { app } = await prependedChat();
    expect(app.state.chair.shift).toBe(true);
  });

  it("sets shift when loadOlder prepends under a pinned CLI join row", async () => {
    const { app } = readyChat(
      [
        { id: "cli-join:1", kind: "model_change", text: "codex from here", order: [0, 0] },
        { id: "later", kind: "assistant", text: "second", order: [2, 0] },
      ],
      () => ({ rows: [{ id: "older", kind: "assistant", text: "first", order: [1, 0] }] }),
    );

    await app.reading.loadOlder();
    expect(app.state.chair.shift).toBe(true);
  });

  it("sets shift when loadOlder prepends above queued rows on an empty log", async () => {
    const { app } = readyChat([], () => ({
      rows: [{ id: "older", kind: "assistant", text: "first", order: [0, 0] }],
    }));
    app.streaming.applySnapshot(queueSnapshot([{ id: "q1", mode: "queue", text: "next", detail: "Queued" }]));
    app.notify();

    await app.reading.loadOlder();
    expect(app.state.chair.lines.map((line) => line.id)).toEqual(["older", "q1"]);
    expect(app.state.chair.shift).toBe(true);
  });

  it("sets shift when loadOlder removes a line from the start", async () => {
    const { app } = readyChat(
      [
        { id: "first", kind: "assistant", text: "one", order: [2, 0] },
        { id: "second", kind: "assistant", text: "two", order: [3, 0] },
      ],
      () => ({ rows: [], remove: ["first"] }),
    );

    await app.reading.loadOlder();
    expect(app.state.chair.lines.map((line) => line.id)).toEqual(["second"]);
    expect(app.state.chair.shift).toBe(true);
  });

  it("keeps shift false when loadOlder leaves the start unchanged", async () => {
    let reply: OlderReply = { rows: [] };
    const { app, chat } = readyChat(
      [{ id: "later", kind: "assistant", text: "two", order: [2, 0] }],
      () => reply,
    );

    await app.reading.loadOlder();
    expect(app.state.chair.shift).toBe(false);

    chat.older = 5;
    reply = { rows: [{ id: "hidden", kind: "system", text: "", system_kind: "unmapped", collapsed: true, order: [0, 0] }] };
    await app.reading.loadOlder();
    expect(app.state.chair.shift).toBe(false);
  });

  it("clears shift when applySnapshot changes the queue", async () => {
    const { app } = await prependedChat();
    expect(app.state.chair.shift).toBe(true);

    app.streaming.applySnapshot(queueSnapshot([{ id: "q1", mode: "queue", text: "next", detail: "Queued" }]));
    app.notify();
    expect(app.state.chair.shift).toBe(false);
  });

  it("clears shift when chatExpand preferences change", async () => {
    const { app } = await prependedChat();
    expect(app.state.chair.shift).toBe(true);

    app.draft.tree = { ...tree([]), prefs: { chatExpand: { thinking: true } } };
    app.notify();
    expect(app.state.chair.shift).toBe(false);
  });

  it("clears shift after streaming.reset drops the built cache", async () => {
    const { app } = await prependedChat();
    expect(app.state.chair.shift).toBe(true);

    // Keep the tail reload pending so notify rebuilds lines right after freshReaderState.
    app.api.rows = () => new Promise(() => {});
    void app.streaming.reset("chat:chair");
    app.notify();
    expect(app.state.chair.shift).toBe(false);
  });
});
