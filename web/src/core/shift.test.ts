import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Api, type Row, type Snapshot } from "./api";
import { App } from "./app";
import type { TreeView } from "./nav";

function makeApp(nextRows: () => Row[]) {
  const api = new Api("token", () =>
    Promise.resolve(
      Response.json({
        page: { start_offset: 0, end_offset: 20 },
        rows: nextRows().map(({ kind, ...rest }) => ({ ...rest, body: { kind } })),
        usage: null,
      }),
    ),
  );
  return new App(api);
}

function makeSnapshot(queue: { id: string; text: string; detail: string; mode: string }[]): Snapshot {
  return {
    version: 1,
    sessions: [
      {
        id: "chat",
        cwd: "/tmp",
        created_at: 1,
        chair_provider: "agy",
        adapter: "tmux",
        project: null,
        workspace: null,
        chair_log: "/tmp/log",
      },
    ],
    agents: {
      chat: [
        {
          id: "orchestrator",
          role: "chair",
          state: "working",
          alive: true,
          provider: "agy",
          queue,
        },
      ],
    },
  };
}

function makeTree(thinking: boolean): TreeView {
  return {
    version: 1,
    revision: "1",
    view: "workspaces",
    sections: [],
    chats: [],
    projects: [],
    workspaces: {},
    selectedRow: null,
    archivedStatus: null,
    choicesError: null,
    prefs: {
      chatExpand: {
        thinking,
        toolGroups: true,
        commands: "collapsed",
        edits: "collapsed",
        otherTools: "collapsed",
      },
    },
  };
}

beforeEach(() => {
  const store = new Map<string, string>();
  vi.stubGlobal("localStorage", {
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => store.set(k, v),
    removeItem: (k: string) => store.delete(k),
  });
  vi.stubGlobal("requestAnimationFrame", () => 0);
  vi.stubGlobal("document", { activeElement: null });
});

afterEach(() => vi.unstubAllGlobals());

describe("transcript shift flag", () => {
  it("sets shift only on a real prepend and clears it on queue and expand updates", async () => {
    let reply: Row[] = [{ id: "older", kind: "assistant", text: "first", order: [0, 0] }];
    const app = makeApp(() => reply);
    app.draft.openId = "chat";
    const chat = app.reading.newChat("chat");
    Object.assign(chat, {
      state: "ready",
      rows: [{ id: "later", kind: "assistant", text: "second", order: [2, 0] }],
      older: 10,
    });
    app.notify();

    await app.reading.loadOlder();
    expect(app.state.chair.shift).toBe(true);

    // A queued message arriving via snapshot appends at the end, not a prepend.
    app.streaming.applySnapshot(makeSnapshot([{ id: "q1", mode: "queue", text: "next", detail: "Queued" }]));
    app.notify();
    expect(app.state.chair.shift).toBe(false);

    // Changing chat expand preferences rebuilds lines in place, not a prepend.
    chat.older = 5;
    reply = [{ id: "earliest", kind: "assistant", text: "zero", order: [0, -1] }];
    await app.reading.loadOlder();
    expect(app.state.chair.shift).toBe(true);

    app.draft.tree = makeTree(true);
    app.notify();
    expect(app.state.chair.shift).toBe(false);

    // A loadOlder reply that prepends no rows before the current first row does not set shift.
    chat.older = 5;
    reply = [];
    await app.reading.loadOlder();
    expect(app.state.chair.shift).toBe(false);
  });
});
