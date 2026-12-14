import { describe, expect, it, vi } from "vitest";
import { ApiError, type Api, type Snapshot } from "./api";
import { App } from "./app";
import { type ChoiceOp, type SidebarRow, type Tab, type Tabs, type TreeView } from "./nav";
import { folderFacts } from "./nav-fixtures";

const workspace = "/r/app";
const tab = (session: string): Tab => ({
  id: session, session, title: session, status: null, badge: null, canClose: true, canHide: true,
  pending: null, fields: [], children: null,
});

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>((done) => { resolve = done; });
  return { promise, resolve };
}

function harness(options: { live?: boolean; beforeClose?: () => Promise<void>; beforeTabs?: () => Promise<void>; refuse?: boolean; failArchive?: boolean } = {}) {
  const writes: ChoiceOp[] = [];
  const actions: string[] = [];
  const notices: string[] = [];
  let revision = 1;
  let tabs: Tabs = { workspace, tabs: [tab("older"), tab("next"), tab("open")],
    history: [], selectedChat: "open", previousRecent: null, nextRecent: null, stepTargets: {} };

  const row: SidebarRow = {
    id: workspace, kind: "workspace", depth: 0, parentId: null, expanded: true, hasChildren: false,
    childrenSummary: null, title: "app", detail: "", status: null, counts: [], age: null, help: "app",
    pinned: false, archived: false, missing: false, newChatEnabled: true, startsChatWorktree: false, dimmed: false, fields: [],
    selection: { workspace, chat: null, agentSession: null, agent: null },
  };

  const tree = (): TreeView => {
    const chats: SidebarRow[] = tabs.tabs.map((t) => ({
      ...row, id: `chat:${t.session}`, kind: "chat", selection: { ...row.selection!, chat: t.session },
    }));
    return {
      version: 1, revision: `rev-${revision}`, view: "workspaces", selectedRow: null, archivedStatus: null,
      choicesError: null, prefs: {}, chats,
      projects: [{ path: "/r", title: "r", folder: false }], workspaces: { [workspace]: folderFacts("/r", "app") },
      sections: [{ id: "/r", kind: "project", path: "/r", folder: false, collapseId: "project:/r", expanded: true,
        title: "r", status: null, fields: [], rows: [row, ...chats] }],
    };
  };

  const snapshot: Snapshot = {
    version: 1, sessions: ["older", "next", "open"].map((id) => ({ id, cwd: workspace, workspace, project: "/r", created_at: 1, chair_provider: null, adapter: null })),
    agents: options.live ? { open: [{ id: "orchestrator", role: "o", state: "working", alive: true }] } : {},
  };
  const remove = (session: string) => {
    const remaining = tabs.tabs.filter((t) => t.session !== session);
    tabs = { ...tabs, tabs: remaining, selectedChat: tabs.selectedChat === session ? remaining.at(-1)?.session ?? null : tabs.selectedChat };
  };

  const api = {
    post: vi.fn(),
    snapshot: () => Promise.resolve(snapshot),
    tree: () => Promise.resolve(tree()),
    tabs: async () => {
      await options.beforeTabs?.();
      return { version: revision, revision: `rev-${revision}`, view: tabs };
    },
    rows: () => Promise.resolve({ page: { start_offset: 0, end_offset: 0 }, rows: [], usage: null }),

    choice: async (_revision: string, op: ChoiceOp) => {
      writes.push(op);
      if (op.op === "close_tab") {
        await options.beforeClose?.();
        if (options.refuse) throw new ApiError(409, "choices revision is stale");
        if (!tabs.tabs.some((t) => t.id === op.chat)) throw new ApiError(400, "tab is not open");
        remove(op.chat);
      }
      if (op.op === "selected_chat") tabs = { ...tabs, selectedChat: op.chat };
      revision++;
      return { revision: `rev-${revision}`, version: revision };
    },

    action: (path: string) => {
      actions.push(path);
      if (path === "/api/sessions/archive") {
        if (options.failArchive) return Promise.reject(new ApiError(500, "archive failed"));
        remove("open");
      }
      return Promise.resolve();
    },
  } as unknown as Api;

  const app = new App(api);
  app.draft.workspace = workspace;
  app.draft.openId = "open";
  app.draft.tabs = tabs;
  app.draft.tree = tree();
  app.draft.snapshot = snapshot;
  app.restored = true;
  app.revision = "rev-1";
  app.notice = (text) => notices.push(text);
  return { app, writes, actions, notices };
}

describe("stale tab reads", () => {
  it("publishes a reordered strip when its only push precedes the write reply", async () => {
    const { app } = harness();
    const saved = deferred();
    const next = { revision: "rev-2", version: 2 };
    const { tabs: view, tree } = app.draft;
    if (!view || !tree) throw new Error("Expected a loaded workspace");
    vi.spyOn(app.api, "choice").mockReturnValue(saved.promise.then(() => next));
    vi.spyOn(app.api, "tree").mockResolvedValue({ ...tree, ...next });
    vi.spyOn(app.api, "tabs").mockResolvedValue({ ...next, view: { ...view, tabs: [...view.tabs].reverse() } });
    const writing = app.navigation.choose({ op: "move_tab", workspace, chat: "open", target: "older" });
    await app.navigation.refreshSnapshot();
    saved.resolve();
    await writing;
    await app.snapshotBusy;
    expect(app.state.tabs?.tabs[0].session).toBe("open");
  });

  it.each(["snapshot", "tabs"] as const)("recovers on a push after a stalled %s", async (key) => {
    vi.useFakeTimers();
    try {
      const { app } = harness();
      const read = vi.spyOn(app.api, key).mockReturnValueOnce(new Promise<never>(() => {}));
      void app.navigation.refreshSnapshot();
      void app.navigation.refreshSnapshot();
      await vi.advanceTimersByTimeAsync(5_000);
      expect(read).toHaveBeenCalledTimes(2);
      expect(app.snapshotBusy).toBeNull();
      expect(app.state.error).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it.each(["close", "select"])("does not reopen an old %s selection on a newer revision", async (action) => {
    const { app, writes } = harness();
    const previous = app.draft.tabs;
    if (!previous) throw new Error("Expected a tab strip");
    vi.spyOn(app.api, "tabs").mockImplementationOnce(() => {
      app.revision = "rev-3";
      return Promise.resolve({ version: 2, revision: "rev-2", view: { ...previous, selectedChat: "older" } });
    });

    if (action === "close") await app.navigation.closeTab();
    else await app.navigation.selectWorkspace(workspace);
    await app.snapshotBusy;
    await app.writes;
    expect(writes).not.toContainEqual({ op: "open_tab", workspace, chat: "older" });
  });

  it.each(["close", "select"])("ignores a %s reply that crosses a choice conflict", async (action) => {
    const reading = deferred();
    const strip = deferred();
    const recovery = deferred();
    const { app, writes } = harness({ beforeTabs: () => recovery.promise });
    const previous = app.draft.tabs;
    if (!previous) throw new Error("Expected a tab strip");
    vi.spyOn(app.api, "tabs").mockImplementationOnce(async () => {
      reading.resolve();
      await strip.promise;
      return { version: 2, revision: "rev-2", view: { ...previous, selectedChat: "next" } };
    });
    const operation = action === "close" ? app.navigation.closeTab() : app.navigation.selectWorkspace(workspace);
    await reading.promise;

    vi.spyOn(app.api, "choice").mockRejectedValueOnce(new ApiError(409, "choices revision is stale"));
    await app.navigation.choose({ op: "pin", workspace });
    strip.resolve();
    await operation;
    expect(app.draft.openId).toBe(action === "close" ? null : "open");
    recovery.resolve();
    await app.snapshotBusy;
    await app.writes;
    expect(writes.map((op) => op.op)).toEqual([action === "close" ? "close_tab" : "selected_chat"]);
  }, 1_000);
});

describe("closing tabs", () => {
  it("queues only one × close per tab while a different close runs", async () => {
    const started = deferred();
    const first = deferred();
    const { app, writes } = harness({ beforeClose: () => {
      started.resolve();
      return first.promise;
    } });
    const closing = app.navigation.closeTab("older");
    await started.promise;
    const later = [app.navigation.closeTab("next"), app.navigation.closeTab("next")];
    first.resolve();
    await Promise.all([closing, ...later]);

    expect(writes.flatMap((op) => op.op === "close_tab" ? [op.chat] : [])).toEqual(["older", "next"]);
  }, 1_000);

  it("drops a × for the tab that ⌘W is closing even when the strip refresh fails", async () => {
    const reading = deferred();
    const strip = deferred();
    const { app, writes } = harness({ beforeTabs: async () => {
      reading.resolve();
      await strip.promise;
      throw new Error("strip unavailable");
    } });
    const closing = app.navigation.closeTab();
    await reading.promise;
    const duplicate = app.navigation.closeTab("open");
    strip.resolve();
    await Promise.all([closing, duplicate]);

    expect(writes.flatMap((op) => op.op === "close_tab" ? [op.chat] : [])).toEqual(["open"]);
  }, 1_000);

  it.each(["current", "failed"])("skips a duplicate × after ⌘W with a %s strip read", async (kind) => {
    const started = deferred();
    const first = deferred();
    const { app, writes } = harness({ beforeClose: () => {
      started.resolve();
      return first.promise;
    } });
    if (kind === "failed") vi.spyOn(app.api, "tabs").mockRejectedValue(new Error("strip unavailable"));
    const closing = app.navigation.closeTab("older");
    await started.promise;
    const later = [app.navigation.closeTab(), app.navigation.closeTab("open")];
    first.resolve();
    await Promise.all([closing, ...later]);

    expect(writes.flatMap((op) => op.op === "close_tab" ? [op.chat] : [])).toEqual(["older", "open"]);
  }, 1_000);

  it("lets a later close run after a strip read never settles", async () => {
    vi.useFakeTimers();
    try {
      const { app, writes } = harness({ beforeTabs: () => new Promise(() => {}) });
      const settled = vi.fn();
      const closing = Promise.all([app.navigation.closeTab(), app.navigation.closeTab("next")]).then(settled);
      await vi.advanceTimersByTimeAsync(4999);
      expect(writes.filter((op) => op.op === "close_tab")).toHaveLength(1);
      expect(settled).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(1);
      expect(writes.flatMap((op) => op.op === "close_tab" ? [op.chat] : [])).toEqual(["open", "next"]);
      expect(settled).toHaveBeenCalledOnce();
      await closing;
    } finally {
      vi.useRealTimers();
    }
  });

  it("runs only explicit closes queued before Flow opened", async () => {
    const first = deferred();
    const { app, writes } = harness({ beforeClose: () => first.promise });
    const closing = [app.navigation.closeTab("older"), app.navigation.closeTab(), app.navigation.closeTab("next")];
    app.navigation.showFlow();
    first.resolve();
    await Promise.all(closing);

    expect(writes.flatMap((op) => op.op === "close_tab" ? [op.chat] : [])).toEqual(["older", "next"]);
    expect(app.draft.surface).toBe("flow");
    expect(app.draft.openId).toBe("open");
  }, 1_000);

  it("leaves a completed handoff behind Flow when an older tab close finishes", async () => {
    const reading = deferred();
    const strip = deferred();
    const { app } = harness({ beforeTabs: () => {
      reading.resolve();
      return strip.promise;
    } });
    vi.spyOn(app.api, "post").mockResolvedValue({ session: "older" });
    vi.spyOn(app.navigation, "refreshSnapshot").mockResolvedValue(undefined);

    const closing = app.navigation.closeTab("open");
    app.navigation.showFlow();
    await reading.promise;
    expect(await app.life.switchModel("open", "codex", "gpt-5", null)).toBe(true);
    expect(app.draft.openId).toBe("older");
    strip.resolve();
    await closing;

    expect(app.draft.surface).toBe("flow");
    expect(app.draft.openId).toBe("older");
  }, 1_000);

  it("leaves the nav sequence unchanged when a background tab closes", async () => {
    const { app } = harness();
    const seq = app.navSeq;
    await app.navigation.closeTab("older");
    expect(app.navSeq).toBe(seq);
    expect(app.draft.openId).toBe("open");
    expect(app.navigation.closedTabs).toEqual(["older"]);
  });

  it("closes a failed start then the composer while Flow is on screen", async () => {
    const { app, writes } = harness();
    app.navigation.showFlow();
    const start = { id: "s1", cwd: workspace, place: { kind: "here" as const }, from: workspace, title: "New chat", prompt: "", run: { role: "chat", run: null }, steps: [], workspace: null, branch: null, setup: null, error: "failed", queued: [], draft: "" };
    const composer = { cwd: workspace, place: { kind: "here" as const }, text: "Kept", run: null, seq: 1, nav: app.navSeq };
    const state = app.newChat.state;
    Object.assign(state, { composer, starts: { s1: start }, viewing: { id: "s1", nav: app.navSeq } });

    await app.navigation.closeTab();
    expect(app.newChat.state.starts).toEqual({});
    expect(app.newChat.composing()?.text).toBe("Kept");

    await app.navigation.closeTab();
    expect(app.newChat.composing()).toBeNull();
    expect(app.draft.surface).toBe("flow");
    expect(app.draft.openId).toBe("open");
    expect(writes).toEqual([]);
  });

  it("does not queue a bare close pressed on Flow even if Back runs before the queue", async () => {
    const { app, writes } = harness();
    app.navigation.showFlow();
    const closing = app.navigation.closeTab();
    app.navigation.followHistory("/chat/open");
    await closing;

    expect(app.draft.surface).toBe("chats");
    expect(app.draft.openId).toBe("open");
    expect(writes).toEqual([]);
  }, 1_000);

  it("reports a burst of refused closes only once", async () => {
    const { app } = harness({ refuse: true, beforeTabs: () => new Promise(() => {}) });
    app.notice = vi.fn();
    await Promise.all([app.navigation.closeTab(), app.navigation.closeTab()]);
    expect(app.notice).toHaveBeenCalledTimes(1);
  }, 1_000);

  it("does not add a refused close to the reopen list", async () => {
    const { app } = harness({ refuse: true });
    await app.navigation.closeTab();
    expect(app.navigation.closedTabs).toEqual([]);
    expect(app.draft.openId).toBe("open");
  });

  it("puts an archived chat after older closed tabs and offers Undo only after success", async () => {
    const { app } = harness();
    app.navigation.closedTabs = ["older"];
    app.notice = vi.fn();
    await app.life.endChat("open", true);
    expect(app.navigation.closedTabs).toEqual(["older", "open"]);
    expect(app.notice).toHaveBeenCalledWith("Chat archived.", false, expect.objectContaining({ label: "Undo", run: expect.any(Function) }));
    app.sidebar.unarchive = vi.fn();
    app.navigation.reopenTab();
    expect(app.sidebar.unarchive).toHaveBeenCalledWith("open");
  });

  it("does not offer Undo or change the reopen list when archive fails", async () => {
    const { app } = harness({ failArchive: true });
    app.navigation.closedTabs = ["older"];
    app.notice = vi.fn();
    await app.life.endChat("open", true);
    expect(app.navigation.closedTabs).toEqual(["older"]);
    expect(app.notice).not.toHaveBeenCalledWith("Chat archived.", false, expect.anything());
  });

});
