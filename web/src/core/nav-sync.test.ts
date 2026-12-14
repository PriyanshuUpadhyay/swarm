import { describe, expect, it } from "vitest";
import { ApiError, type Api, type Snapshot } from "./api";
import { App } from "./app";
import { chair } from "./chat-fixtures";
import { type ChoiceOp, type SidebarRow, type Tab, type Tabs, type TabsView, type TreeView } from "./nav";
import { folderFacts } from "./nav-fixtures";

const workspace = "/r/app";
const row: SidebarRow = {
  id: workspace, kind: "workspace", depth: 0, parentId: null, expanded: true, hasChildren: false,
  childrenSummary: null, title: "app", detail: "", status: null, counts: [], age: null, help: "app",
  pinned: false, archived: false, missing: false, newChatEnabled: true, startsChatWorktree: false, dimmed: false, fields: [],
  selection: { workspace, chat: null, agentSession: null, agent: null },
};
const tree: TreeView = {
  version: 1, revision: "rev-1", view: "workspaces", selectedRow: null, archivedStatus: null,
  choicesError: null, prefs: {}, chats: [],
  projects: [{ path: "/r", title: "r", folder: false }], workspaces: { [workspace]: folderFacts("/r", "app") },
  sections: [{ id: "/r", kind: "project", path: "/r", folder: false, collapseId: "project:/r", expanded: true,
    title: "r", status: null, fields: [], rows: [row] }],
};
const snapshot: Snapshot = {
  version: 1, agents: {},
  sessions: ["next", "old", "other"].map((id) => ({ id, cwd: workspace, workspace, project: "/r", created_at: 1, chair_provider: null, adapter: null })),
};
const tab = (session: string, pending: Tab["pending"] = null): Tab => ({
  id: session, session, title: session, status: null, badge: null, canClose: true, canHide: true,
  pending, fields: [], children: null,
});
const strip = (tabs = [tab("next")], selectedChat: string | null = "next"): Tabs => ({
  workspace, tabs, history: [], selectedChat, previousRecent: null, nextRecent: null, stepTargets: {},
});
const reply = (view: Tabs): TabsView => ({ version: 1, revision: "rev-1", view });

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => { resolve = done; });
  return { promise, resolve };
}

function harness(options: { tree?: TreeView; tabs?: () => Promise<TabsView>; snapshot?: () => Promise<Snapshot>; choice?: (revision: string) => Promise<{ revision: string; version: number }> } = {}) {
  const writes: ChoiceOp[] = [];
  const api = {
    snapshot: options.snapshot ?? (async () => snapshot),
    tree: async () => options.tree ?? tree,
    tabs: options.tabs ?? (async () => reply(strip())),
    rows: async () => ({ page: { start_offset: 0, end_offset: 0 }, rows: [], usage: null }),
    choice: async (revision: string, op: ChoiceOp) => {
      writes.push(op);
      return options.choice ? options.choice(revision) : { revision: "rev-2", version: 2 };
    },
  } as unknown as Api;

  const app = new App(api);
  app.draft.workspace = workspace;
  app.restored = true;
  app.revision = "rev-1";
  return { app, writes };
}

describe("choices during recovery", () => {
  it("keeps a confirmed revision when a busy read returns the same choices", async () => {
    const { app, writes } = harness({ tree: { ...tree, revision: "rev-2", choicesError: "choices busy" } });
    await app.navigation.choose({ op: "pin", workspace });
    await app.navigation.refreshSnapshot();

    expect(await app.navigation.choose({ op: "unpin", workspace })).toBe(true);
    expect(writes.map((op) => op.op)).toEqual(["pin", "unpin"]);
  });

  it("does not save a deferred click after the workspace leaves the live catalog", async () => {
    const pending = deferred<TabsView>();
    const { app, writes } = harness({
      tree: { ...tree, revision: "rev-2", sections: [], workspaces: {} },
      tabs: () => pending.promise,
      choice: () => Promise.reject(new ApiError(409, "choices revision is stale")),
    });
    app.draft.snapshot = snapshot;
    await app.navigation.choose({ op: "pin", workspace });
    app.navigation.openChat("other");
    pending.resolve(reply(strip([], null)));
    await app.snapshotBusy;
    await app.writes;

    expect(writes.map((op) => op.op)).toEqual(["pin"]);
  });

  it.each(["earlier", "sibling"])("saves a live continuation link after a busy read (%s session)", async (link) => {
    const catalog = { ...tree, chats: [
      { ...row, kind: "chat" as const, id: "chat:first", selection: { workspace, chat: "other", agentSession: null, agent: null } },
    ] };
    const parent = link === "earlier" ? "old" : "first";
    const linked = { ...snapshot, sessions: [
      { ...snapshot.sessions[0], id: "first" },
      ...snapshot.sessions.map((s) => ({ ...s, continuation_of: s.id === "other" ? parent : s.id === "old" ? "first" : null })),
    ] };
    const { app, writes } = harness({ tree: catalog, snapshot: () => Promise.resolve(linked) });
    app.draft.snapshot = linked;
    app.revision = null;

    app.navigation.openChat("old");
    await app.snapshotBusy;
    await app.writes;
    app.api.tabs = () => Promise.resolve(reply(strip([tab("next"), { ...tab("other"), id: "first" }, tab("last")], "other")));
    await app.navigation.refreshSnapshot();
    expect(app.state.openId).toBe("old");
    expect(writes.map((op) => op.op)).toEqual(["open_tab", "selected_chat"]);
    app.navigation.stepChat(1);
    expect(app.state.openId).toBe("last");
  });

  it("follows a switch in another window without writing choices", async () => {
    const { app, writes } = harness({
      tree: { ...tree, chats: [{ ...row, kind: "chat", id: "chat:old", selection: { workspace, chat: "next", agentSession: null, agent: null } }] },
      tabs: () => Promise.resolve(reply(strip([{ ...tab("next"), id: "old" }]))),
      snapshot: () => Promise.resolve({ ...snapshot, sessions: snapshot.sessions.map((s) =>
        s.id === "next" ? { ...s, continuation_of: "old" } : s) }),
    });
    app.draft.snapshot = { ...snapshot, sessions: snapshot.sessions.slice(1) };
    app.draft.tabs = strip([tab("old")], "old");
    app.navigation.openChat("old", undefined, { write: false });
    await app.navigation.refreshSnapshot();
    expect(app.state.openId).toBe("next");
    expect(writes).toEqual([]);
  });

  it("does not replace a confirmed favorite if the updated list cannot be read", async () => {
    const { app, writes } = harness();
    app.draft.tree = tree;
    app.api.tree = () => Promise.reject(new Error("offline"));
    const warnings: string[] = [];
    app.notice = (text) => warnings.push(text);

    await Promise.all(["a", "b"].map((model) => app.settings.toggleFavorite({ provider: "pi", model })));
    expect(writes).toHaveLength(1);
    expect(warnings.join(" ")).toContain("offline");
  });

  it("reports one conflict for queued favorites without replaying the second click", async () => {
    const pending = deferred<TabsView>();
    const warnings: string[] = [];
    const { app, writes } = harness({
      tabs: () => pending.promise,
      choice: () => Promise.reject(new ApiError(409, "choices revision is stale")),
    });
    app.draft.tree = tree;
    app.notice = (text) => warnings.push(text);

    await Promise.all(["a", "b"].map((model) => app.settings.toggleFavorite({ provider: "pi", model })));
    pending.resolve(reply(strip()));
    await app.snapshotBusy;
    expect(warnings).toHaveLength(1);
    expect(writes).toHaveLength(1);
  });
});

describe("consistent snapshot reads", () => {
  it("does not install the late tree from a failed snapshot over a newer read", async () => {
    const old = deferred<TreeView>();
    const { app } = harness();
    app.api.snapshot = () => Promise.reject(new Error("offline"));
    app.api.tree = () => old.promise;
    await app.navigation.refreshSnapshot();

    app.api.snapshot = () => Promise.resolve(snapshot);
    app.api.tree = () => Promise.resolve({ ...tree, revision: "rev-2" });
    app.api.tabs = () => Promise.resolve({ ...reply(strip()), revision: "rev-2" });
    await app.navigation.refreshSnapshot();
    old.resolve(tree);
    await app.writes;
    await old.promise;

    expect(app.draft.tree?.revision).toBe("rev-2");
    expect(app.revision).toBe("rev-2");
  });

  it("follows only a strip matching the accepted tree revision", async () => {
    let reads = 0;
    const { app } = harness({
      tree: { ...tree, revision: "rev-2" },
      tabs: () => Promise.resolve(++reads === 1 ? reply(strip()) :
        { ...reply(strip([tab("next"), tab("other")], "other")), revision: "rev-2" }),
    });
    await app.navigation.refreshSnapshot();
    expect(app.state.openId).toBe("other");
    expect(reads).toBe(2);
  });
});

describe("sync after a fresh strip read", () => {
  it("opens the selected chat with no sidebar row from a workspace landing without writing choices", async () => {
    const { app, writes } = harness();
    await app.navigation.refreshSnapshot();
    expect(app.state.openId).toBe("next");
    expect(writes).toEqual([]);
  });

  it("restores a selection with no sidebar row through the first tree's workspace fallback", async () => {
    const { app, writes } = harness({ tree: { ...tree, selectedRow: workspace } });
    app.restored = false;
    app.draft.workspace = null;
    await app.navigation.refreshSnapshot();
    expect(app.state.workspace).toBe(workspace);
    expect(app.state.openId).toBe("next");
    expect(writes).toEqual([]);
  });

  it("opens the strip selected chat after the open chat's tab closes elsewhere", async () => {
    const { app, writes } = harness();
    app.draft.openId = "old";
    await app.navigation.refreshSnapshot();
    expect(app.state.openId).toBe("next");
    expect(writes).toEqual([]);
  });

  it.each<Tab["pending"]>([null, "starting", "failed", "closing"])("keeps the open chat when its tab is present with pending %s", async (pending) => {
    const { app } = harness({ tabs: async () => reply(strip([tab("next"), tab("old", pending)])) });
    app.draft.openId = "old";
    await app.navigation.refreshSnapshot();
    expect(app.state.openId).toBe("old");
  });

  it.each([null, "old"])("keeps open chat %s when the strip has no selected chat", async (open) => {
    const { app } = harness({ tabs: async () => reply(strip([], null)) });
    app.draft.openId = open;
    await app.navigation.refreshSnapshot();
    expect(app.state.openId).toBe(open);
  });

  it.each([{ name: "an empty strip", tabs: [] }, { name: "a strip with another chat", tabs: [tab("other")] }])("keeps the workspace landing when selectedChat has no tab in $name", async ({ tabs }) => {
    const { app, writes } = harness({ tabs: async () => reply(strip(tabs, "old")) });
    await app.navigation.refreshSnapshot();
    expect(app.state.openId).toBeNull();
    expect(writes).toEqual([]);
  });

  it("does not restore a chat left after archive while a fresh strip still lists it", async () => {
    const { app, writes } = harness({ tabs: async () => reply(strip([tab("old")], "old")) });
    app.draft.openId = "old";
    app.navigation.leaveChat("old");
    await app.navigation.refreshSnapshot();
    expect(app.state.openId).toBeNull();
    await app.navigation.refreshSnapshot();
    expect(app.state.openId).toBeNull();
    expect(writes).toEqual([]);
  });

  it.each([true, false])("an explicit openChat clears the left chat record with write %s", async (write) => {
    const { app } = harness({ tabs: async () => reply(strip([tab("old")], "old")) });
    app.draft.openId = "old";
    app.navigation.leaveChat("old");
    app.draft.snapshot = snapshot;
    app.navigation.openChat("old", undefined, { write });
    expect(app.state.openId).toBe("old");
    await app.writes;
    app.navigation.openChat("other", undefined, { write: false });
    await app.navigation.refreshSnapshot();
    expect(app.state.openId).toBe("old");
  });

  it("does not sync the Archived view", async () => {
    const { app } = harness({ tree: { ...tree, view: "archived" } });
    app.draft.treeName = "archived";
    await app.navigation.refreshSnapshot();
    expect(app.state.openId).toBeNull();
  });

  it("does not use a cached strip when the workspace read fails", async () => {
    const { app } = harness({ tabs: async () => { throw new ApiError(404, "unknown workspace"); } });
    app.draft.tabs = strip();
    await app.navigation.refreshSnapshot();
    expect(app.state.openId).toBeNull();
  });

  it("does not use a strip for a different workspace", async () => {
    const { app } = harness({ tabs: async () => reply({ ...strip(), workspace: "/r/elsewhere" }) });
    await app.navigation.refreshSnapshot();
    expect(app.state.openId).toBeNull();
  });

  it("does not use a cached strip without a current workspace", async () => {
    const { app } = harness();
    app.draft.workspace = null;
    app.draft.tabs = strip();
    await app.navigation.refreshSnapshot();
    expect(app.state.openId).toBeNull();
  });

  it("does not undo navigation while the strip read is in flight", async () => {
    const tabs = deferred<TabsView>();
    const { app, writes } = harness({ tabs: () => tabs.promise });
    app.draft.snapshot = snapshot;
    const refreshing = app.navigation.refreshSnapshot();
    app.navigation.openChat("other", undefined, { write: false });
    tabs.resolve(reply(strip()));
    await refreshing;
    expect(app.state.openId).toBe("other");
    expect(writes).toEqual([]);
  });

  it("does not sync a read overtaken by a successful choice write", async () => {
    const tabs = deferred<TabsView>();
    const { app } = harness({ tabs: () => tabs.promise });
    const refreshing = app.navigation.refreshSnapshot();
    await app.navigation.choose({ op: "pin", workspace });
    tabs.resolve(reply(strip()));
    await refreshing;
    expect(app.state.openId).toBeNull();
  });

  it("warns once for a stale burst of tab changes and saves the next choice on the reloaded revision", async () => {
    let reloads = 0;
    let version = 2;
    const warnings: string[] = [];
    const { app, writes } = harness({
      tree: { ...tree, revision: "rev-2" },
      tabs: () => Promise.resolve({ ...reply(strip()), revision: "rev-2" }),
      snapshot: () => { reloads++; return Promise.resolve(snapshot); },
      choice: (revision) => {
        if (revision !== `rev-${version}`) return Promise.reject(new ApiError(409, "choices revision is stale"));
        version++;
        return Promise.resolve({ revision: `rev-${version}`, version });
      },
    });

    app.notice = (text) => warnings.push(text);
    app.draft.snapshot = snapshot;
    for (const chat of ["old", "other", "next"]) app.navigation.openChat(chat);
    await app.writes;
    await app.snapshotBusy;

    expect({ requests: writes.length, warnings: warnings.length, reloads }).toEqual({ requests: 1, warnings: 1, reloads: 1 });
    app.navigation.openChat("other", undefined, { history: false });
    app.navigation.openChat("old");
    expect(await app.navigation.choose({ op: "pin", workspace })).toBe(true);
    expect(writes).toEqual([
      { op: "open_tab", workspace, chat: "old" },
      { op: "open_tab", workspace, chat: "other" },
      { op: "selected_chat", workspace, chat: "other", recording_history: false },
      { op: "open_tab", workspace, chat: "old" },
      { op: "selected_chat", workspace, chat: "old", recording_history: true },
      { op: "pin", workspace },
    ]);
  }, 1_000);

  it("does not post a rejected revision again when recovery returns cached choices", async () => {
    const { app, writes } = harness({
      tree: { ...tree, choicesError: "choices busy" },
      choice: () => Promise.reject(new ApiError(409, "choices revision is stale")),
    });

    await app.navigation.choose({ op: "pin", workspace });
    await app.snapshotBusy;
    app.navigation.openChat("other");
    await app.writes;
    expect(writes.map((op) => op.op)).toEqual(["pin"]);
  }, 1_000);

  it("reports the actual choices error if the first sidebar read fails", async () => {
    const { app } = harness({ tree: { ...tree, revision: "", choicesError: "choices busy" } });
    app.revision = null;
    const warnings: string[] = [];
    app.notice = (text) => warnings.push(text);

    await app.navigation.refreshSnapshot();
    await app.navigation.choose({ op: "pin", workspace });
    expect(warnings).toEqual(["choices busy"]);
  }, 1_000);

  it.each(["click", "start", "busy store"])("saves a fresh open after conflict recovery (%s) without replaying the rejected choice", async (action) => {
    const pending = deferred<TabsView>();
    const catalog = { ...tree, revision: "rev-2", chats: [
      { ...row, kind: "chat" as const, id: "other", selection: { workspace, chat: "other", agentSession: null, agent: null } },
    ] };

    const revisions: string[] = [];
    const { app, writes } = harness({
      tree: catalog,
      snapshot: () => Promise.resolve({ ...snapshot, agents: { other: [chair()] },
        sessions: snapshot.sessions.map((s) => ({ ...s, adapter: "tmux-swarm" })) }),
      tabs: () => pending.promise,
      choice: (revision) => {
        revisions.push(revision);
        return revision === "rev-1"
          ? Promise.reject(new ApiError(409, "choices revision is stale"))
          : Promise.resolve({ revision: "rev-3", version: 3 });
      },
    });

    if (action === "busy store") {
      let first = true;
      app.api.tree = () => {
        const result = first ? { ...tree, choicesError: "choices busy" } : catalog;
        first = false;
        return Promise.resolve(result);
      };
    }

    app.draft.tree = catalog;
    app.draft.snapshot = snapshot;

    await app.navigation.choose({ op: "pin", workspace });
    const opening = action === "start" ? app.actions.openNew("other") : app.navigation.openChat("other");
    pending.resolve({ ...reply(strip()), revision: "rev-2" });
    await opening;
    await app.snapshotBusy;
    await app.writes;

    expect(app.state.openId).toBe("other");
    expect(writes.map((op) => op.op)).toEqual(["pin", "open_tab", "selected_chat"]);
    expect(revisions).toEqual(["rev-1", "rev-2", "rev-3"]);
  }, 1_000);

  it("does not sync while a choice write is in flight", async () => {
    const choice = deferred<{ revision: string; version: number }>();
    const { app } = harness({ choice: () => choice.promise });
    const writing = app.navigation.choose({ op: "pin", workspace });
    await app.navigation.refreshSnapshot();
    expect(app.state.openId).toBeNull();
    choice.resolve({ revision: "rev-2", version: 2 });
    await writing;
  });

  it("does not use a read from a workspace left during the request", async () => {
    const tabs = deferred<TabsView>();
    const { app } = harness({ tabs: () => tabs.promise });
    app.draft.tabs = strip();
    const refreshing = app.navigation.refreshSnapshot();
    app.navigation.showHome();
    tabs.resolve(reply(strip()));
    await refreshing;
    expect(app.state.workspace).toBeNull();
    expect(app.state.openId).toBeNull();
  });
});
