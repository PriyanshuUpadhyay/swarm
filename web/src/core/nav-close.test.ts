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

function harness(options: { live?: boolean; beforeClose?: () => Promise<void>; beforeArchive?: () => Promise<void>; beforeTabs?: () => Promise<void>; refuse?: boolean; failArchive?: boolean } = {}) {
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
    snapshot: async () => snapshot,
    tree: async () => tree(),
    tabs: async () => {
      await options.beforeTabs?.();
      return { version: revision, revision: `rev-${revision}`, view: tabs };
    },
    rows: async () => ({ page: { start_offset: 0, end_offset: 0 }, rows: [], usage: null }),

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

    action: async (path: string) => {
      actions.push(path);
      if (path === "/api/sessions/archive") {
        await options.beforeArchive?.();
        if (options.failArchive) throw new ApiError(500, "archive failed");
        remove("open");
      }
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

describe("closing tabs", () => {
  it("runs two fast closes in order and finds the newly open tab for the second press", async () => {
    const first = deferred();
    const { app, writes, notices } = harness({ beforeClose: () => first.promise });
    const closing = [app.navigation.closeTab(), app.navigation.closeTab()];
    await vi.waitFor(() => expect(writes.filter((op) => op.op === "close_tab")).toHaveLength(1));
    first.resolve();
    await Promise.all(closing);
    expect(writes.flatMap((op) => op.op === "close_tab" ? [op.chat] : [])).toEqual(["open", "next"]);
    expect(app.draft.openId).toBe("older");
    expect(app.navigation.closedTabs).toEqual(["open", "next"]);
    expect(notices).toEqual([]);
  });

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

  it("skips a queued × when an earlier queued ⌘W already removed that tab", async () => {
    const started = deferred();
    const first = deferred();
    const { app, writes } = harness({ beforeClose: () => {
      started.resolve();
      return first.promise;
    } });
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

  it("does not add a refused close to the reopen list", async () => {
    const { app } = harness({ refuse: true });
    await app.navigation.closeTab();
    expect(app.navigation.closedTabs).toEqual([]);
    expect(app.draft.openId).toBe("open");
  });

  it.each(["confirm", "cancel"])("keeps a replacement dialog and settles its close after %s", async (action) => {
    const archive = deferred();
    const { app, actions } = harness({ live: true, beforeArchive: () => archive.promise });
    const firstClose = app.life.endChat("open", true);
    const confirming = app.life.confirmed();
    await vi.waitFor(() => expect(actions).toContain("/api/sessions/archive"));
    const settled = vi.fn();
    const secondClose = app.life.endChat("open", true).then(settled);
    const replacement = app.life.dialog("confirm");
    archive.resolve();
    expect(await confirming).toBeNull();
    await firstClose;
    expect(app.life.dialog("confirm")).toBe(replacement);
    expect(settled).not.toHaveBeenCalled();
    if (action === "confirm") expect(await app.life.confirmed()).toBeNull();
    else app.life.close("confirm");
    await vi.waitFor(() => expect(settled).toHaveBeenCalledOnce());
    await secondClose;
    expect(app.life.dialog("confirm")).toBeNull();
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
