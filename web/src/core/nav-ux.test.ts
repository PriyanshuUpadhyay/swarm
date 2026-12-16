import { afterEach, describe, expect, it, vi } from "vitest";
import { chair } from "./chat-fixtures";
import { App } from "./app";
import type { Api, Snapshot } from "./api";
import { chatRows, navRows, paletteSources, recentWork, type SidebarRow, type TreeView } from "./nav";
import { folderFacts } from "./nav-fixtures";

const workspace = "/project/work";
const ws: SidebarRow = {
  id: workspace, kind: "workspace", depth: 0, parentId: null, expanded: false, hasChildren: true,
  childrenSummary: null, title: "Work", detail: "", status: null, counts: [], age: null, help: "",
  pinned: false, archived: false, missing: false, newChatEnabled: true, startsChatWorktree: false, dimmed: false, fields: [],
  selection: { workspace, chat: null, agentSession: null, agent: null },
};
const chat = (id: string): SidebarRow => ({ ...ws, id: `chat:${id}`, kind: "chat", title: id,
  parentId: workspace, depth: 1, selection: { ...ws.selection!, chat: id } });
const tree: TreeView = { version: 1, revision: "r1", view: "workspaces", selectedRow: null,
  archivedStatus: null, choicesError: null, prefs: {}, chats: [chat("one"), chat("two")],
  projects: [{ path: "/project", title: "Project", folder: false }], workspaces: { [workspace]: folderFacts("/project", "Work") },
  sections: [{ id: "project", kind: "project",
    path: "/project", folder: false, collapseId: "project:/project", expanded: true,
    title: "Project", status: null, fields: [], rows: [ws] }] };
const snapshot: Snapshot = { version: 1, agents: { two: [chair()] }, sessions: ["one", "two"].map((id, i) => ({
  id, cwd: workspace, workspace, project: "/project", created_at: i + 1, chair_provider: null, adapter: "pi",
})) };
function harness() {
  const api = { snapshot: async () => snapshot, tree: async (name: string) => name === "archived" ? { ...tree, view: "archived", sections: [] } : tree,
    tabs: () => Promise.resolve({ version: 1, revision: "r1", view: {
      workspace, tabs: [], history: [], selectedChat: null, previousRecent: null, nextRecent: null, stepTargets: {},
    } }),
    rows: async () => ({ page: { start_offset: 0, end_offset: 0 }, rows: [], usage: null }),
    choice: async () => ({ version: 2, revision: "r2" }),
    post: () => Promise.resolve({ start: "s1" }),
    action: () => Promise.resolve(),
  } as unknown as Api;
  const app = new App(api);
  app.draft.tree = tree;
  app.draft.snapshot = snapshot;
  app.draft.rows = navRows(tree);
  app.revision = "r1";
  return app;
}
afterEach(() => vi.unstubAllGlobals());

describe("opening a new chat", () => {
  it("opens an already listed new chat without waiting on another sidebar read", async () => {
    const app = harness();
    const refresh = vi.spyOn(app.api, "snapshot");
    await app.actions.openNew("two");
    expect(refresh).not.toHaveBeenCalled();
    expect(app.draft.openId).toBe("two");
    await app.actions.openNew("one", () => false);
    expect(app.draft.error).toBeNull();
    expect(app.draft.openId).toBe("two");
  });

  it("opens on a matching read without waiting for a later push to finish", async () => {
    const app = harness();
    let release = () => {};
    const later = new Promise<Snapshot>((resolve) => { release = () => resolve(snapshot); });
    vi.spyOn(app.api, "snapshot").mockResolvedValueOnce(snapshot).mockReturnValueOnce(later);
    const choice = vi.spyOn(app.api, "choice");
    vi.spyOn(app.api, "tree").mockResolvedValueOnce(tree).mockResolvedValue({ ...tree, revision: "new" });
    const draining = app.navigation.refreshSnapshot();
    const pushed = app.navigation.refreshSnapshot();

    await app.actions.openNew("two");
    expect(app.draft.openId).toBe("two");
    const early = choice.mock.calls.length;
    release();
    await Promise.all([draining, pushed]);
    await app.writes;
    expect(early).toBe(0);
    expect(choice.mock.calls[0]?.[0]).toBe("new");
  }, 1_000);

  it.each(["working", "blocked"])("opens before a pending push but checks its %s chair before sending the queue", async (state) => {
    vi.useFakeTimers();
    try {
      const app = harness();
      const send = vi.spyOn(app.api, "action");
      await app.newChat.start(workspace, "", { kind: "here" }, { run: null });
      app.newChat.setDraft("s1", "Follow up");
      app.newChat.queue("s1");
      let release = () => {};
      const later = new Promise<Snapshot>((resolve) => {
        release = () => resolve({ ...snapshot, agents: { two: [chair({ state })] } });
      });
      vi.spyOn(app.api, "snapshot").mockResolvedValueOnce(snapshot).mockReturnValueOnce(later);
      const reading = app.navigation.refreshSnapshot();
      const pushed = app.navigation.refreshSnapshot();
      const done = app.newChat.onFrame("chat-start", { start: "s1", step: "done", state: "completed", session: "two" });
      await vi.advanceTimersByTimeAsync(0);
      expect(app.state.openId).toBe("two");
      expect(send).not.toHaveBeenCalled();
      release();
      await Promise.all([reading, pushed, done]);
      expect(send.mock.calls).toEqual(state === "working" ? [["/api/chat/send", { session: "two", agent: "chair", text: "Follow up" }]] : []);
      expect(app.composing.draft("two")).toBe(state === "working" ? "" : "Follow up");
    } finally {
      vi.useRealTimers();
    }
  }, 1_000);

  it("delivers a queued message when the chair appears after moving to another chat", async () => {
    vi.useFakeTimers();
    try {
      const app = harness();
      const send = vi.spyOn(app.api, "action");
      await app.newChat.start(workspace, "", { kind: "here" }, { run: null });
      app.newChat.setDraft("s1", "Follow up");
      app.newChat.queue("s1");
      vi.spyOn(app.api, "snapshot").mockResolvedValueOnce({ ...snapshot, agents: {} });
      const earlier = app.navigation.refreshSnapshot();
      const done = app.newChat.onFrame("chat-start", { start: "s1", step: "done", state: "completed", session: "two" });
      app.navigation.openChat("one", undefined, { write: false });
      await vi.advanceTimersByTimeAsync(500);
      await Promise.all([earlier, done]);
      expect(app.state.openId).toBe("one");
      expect(send.mock.calls).toEqual([["/api/chat/send", { session: "two", agent: "chair", text: "Follow up" }]]);
    } finally {
      vi.useRealTimers();
    }
  }, 1_000);

});

describe("recovering a new chat", () => {
  it("does not save a listed chat against a revision rejected by the refresh", async () => {
    const app = harness();
    app.revision = "older";
    const choice = vi.spyOn(app.api, "choice");
    vi.spyOn(app.api, "tree").mockRejectedValueOnce(new Error("offline"));
    const focused: string[] = [];
    app.navigation.focusOpened = (id) => { focused.push(id); };
    vi.stubGlobal("document", { activeElement: {}, body: {} });

    await app.actions.openNew("two");
    await app.writes;
    expect(choice).not.toHaveBeenCalled();
    expect(focused).toEqual(["two"]);
    vi.unstubAllGlobals();
    vi.spyOn(app.api, "tabs").mockResolvedValue({ version: 1, revision: "r1", view: {
      workspace, history: [], selectedChat: "one", previousRecent: null, nextRecent: null, stepTargets: {},
      tabs: [{ id: "one", session: "one", title: "one", status: null, badge: null, canClose: true, canHide: true,
        pending: null, fields: [], children: null }],
    } });
    await app.navigation.refreshSnapshot();
    expect(app.draft.openId).toBe("two");
  });

  it("bounds a stalled listing and does not write from an unconfirmed chat", async () => {
    vi.useFakeTimers();
    try {
      const app = harness();
      app.draft.snapshot = null;
      vi.spyOn(app.api, "snapshot").mockReturnValue(new Promise(() => {}));
      const choice = vi.spyOn(app.api, "choice");
      const rows = vi.spyOn(app.api, "rows");
      const opened = app.actions.openNew("two");
      await vi.advanceTimersByTimeAsync(5_000);
      await opened;
      expect(choice).not.toHaveBeenCalled();
      expect(rows).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  }, 1_000);

  it.each([workspace, undefined])("does not keep the previous workspace while recovering a start with done.workspace %s", async (reported) => {
    const app = harness();
    app.draft.workspace = "/project/previous";
    app.draft.tree = { ...tree, chats: [] };
    app.draft.snapshot = null;
    const read = vi.spyOn(app.api, "snapshot").mockRejectedValue(new Error("offline"));
    const choice = vi.spyOn(app.api, "choice");
    await app.newChat.start("/project/previous", "Fix", { kind: "new" }, { run: null });
    await app.newChat.onFrame("chat-start", { start: "s1", step: "done", state: "completed", session: "two", workspace: reported });
    await app.snapshotBusy;
    expect(app.state).toMatchObject({ openId: "two", workspace: reported ?? null });
    expect(choice).not.toHaveBeenCalled();

    read.mockResolvedValue(snapshot);
    await app.navigation.refreshSnapshot();
    expect(app.state).toMatchObject({ openId: "two", workspace });
    expect(app.composing.chair("two").unreachable).toBe(false);
    expect(choice).not.toHaveBeenCalled();
  }, 1_000);

  it("requires a fresh pass when a pre-launch snapshot lacks the chair", async () => {
    const app = harness();
    const read = vi.spyOn(app.api, "snapshot").mockResolvedValueOnce({ ...snapshot, agents: {} });
    const earlier = app.navigation.refreshSnapshot();
    await app.actions.openNew("two");
    await earlier;
    expect(read).toHaveBeenCalledTimes(2);
  }, 1_000);

  it.each(["session", "chair", "matching revision"])("refreshes a listed chat missing its %s", async (missing) => {
    const app = harness();
    if (missing === "matching revision") app.revision = "previous";
    else app.draft.snapshot = missing === "session" ? { ...snapshot, sessions: [] } : { ...snapshot, agents: {} };
    const refresh = vi.spyOn(app.api, "snapshot");

    await app.actions.openNew("two");
    expect(refresh).toHaveBeenCalledTimes(1);
    expect(app.state.openId).toBe("two");
  }, 1_000);
});

describe("navigation UX", () => {
  it("finds catalog chats beyond folded and capped rows", () => {
    const catalog = { ...tree, chats: [chat("one"), chat("two")] };
    expect(chatRows(catalog).map((r) => r.title)).toEqual(["one", "two"]);
    expect(paletteSources(catalog, snapshot)[0].chats).toHaveLength(2);
    expect(recentWork(catalog, snapshot).map((r) => r.session)).toEqual(["two", "one"]);
    expect(navRows(catalog).some((r) => r.kind === "chat")).toBe(false);
  });
  it("puts a pinned workspace without chats first in the palette", () => {
    const pinned = "/project/pinned";
    const catalog = { ...tree, workspaces: { ...tree.workspaces, [pinned]: { ...folderFacts("/project", "Pinned worktree"), pinned: true } } };
    expect(paletteSources(catalog, snapshot).map((item) => item.path)).toEqual([pinned, workspace]);
  });
  it("selects and expands a folded project when opening one of its chats", () => {
    const app = harness();
    const project = { ...tree.sections[0], expanded: false };
    app.draft.tree = { ...tree, sections: [project] };
    app.draft.rows = navRows(app.draft.tree);
    app.draft.workspace = "/other";
    const choose = vi.spyOn(app.navigation, "choose").mockResolvedValue(true);

    app.navigation.openChat("two");

    expect({ selected: app.draft.selected, expansion: choose.mock.calls.find(([op]) => op.op === "expand")?.[0] })
      .toEqual({ selected: project.id, expansion: { op: "expand", id: project.collapseId } });
  });

  it("keeps live navigation data when the sidebar shows archives", async () => {
    const app = harness();
    app.restored = true;
    app.sidebar.setTreeName("archived");
    await app.navigation.refreshSnapshot();
    expect(app.draft.tree?.view).toBe("workspaces");
    expect(app.draft.rows).toEqual([]);
    expect(paletteSources(app.draft.tree, app.draft.snapshot)).toHaveLength(1);
  });
  it("steps over an empty worktree to the next one with a chat, even if folded", () => {
    const app = harness();
    const empty = "/project/empty";
    const folded = "/project/folded";
    app.draft.workspace = workspace;
    const next = chat("folded");
    app.draft.tree = { ...tree, chats: [...tree.chats, { ...next, selection: { ...next.selection!, workspace: folded } }],
      workspaces: { ...tree.workspaces, [empty]: folderFacts("/project", "Empty"), [folded]: folderFacts("/project", "Folded") } };
    const select = vi.spyOn(app.navigation, "selectWorkspace").mockResolvedValue();
    app.navigation.stepWorkspace(1);
    expect(select).toHaveBeenCalledWith(folded, undefined);
  });
  it("reports a failed chat link before restoring the saved selection", () => {
    const app = harness();
    Object.defineProperty(app, "urlChat", { value: "missing" });
    app.notice = vi.fn();
    app.navigation.afterNav(null);
    expect(app.notice).toHaveBeenCalledWith("This chat link is unavailable. The chat may be archived or removed.", true);
  });
  it.each([null, "archived", "read-only"])("explains why New Chat cannot run in %s", async (reason) => {
    const app = harness();
    if (reason) {
      app.draft.workspace = workspace;
      app.draft.tree = { ...tree, workspaces: { [workspace]: folderFacts("/project", "Work", { newChatEnabled: false, archived: reason === "archived" }) } };
    }
    app.notice = vi.fn();
    await app.actions.startChat();
    expect(app.notice).toHaveBeenCalledWith(reason ? `This workspace is ${reason}.` : "Pick a workspace to start a chat.");
  });
  it("disables palette actions whose command cannot run and checks again on execution", () => {
    const app = harness();
    app.actions.setPalette(true);
    const find = app.actions.paletteItems().find((item) => item.id === "action:find.open")!;
    expect(find.disabledReason).toBeTruthy();
    app.reading.openFind = vi.fn();
    find.run();
    expect(app.reading.openFind).not.toHaveBeenCalled();
  });
  it("lists shortcut commands in the palette", () => {
    const app = harness();
    const items = app.actions.paletteItems();
    expect(items.find((item) => item.id === "action:recent.closed")?.shortcut).toBe("Shift+Meta+T");
    expect(app.registry.list().find((item) => item.id === "chat.9")?.chord).toBe("Meta+9");
  });
  it("does not run tree commands from the page body or a row button", () => {
    const app = harness();
    const button = { closest: (selector: string) => selector.includes("button") ? {} : {} };
    const body = { closest: () => null };
    const doc: { body: object; activeElement: { closest: (selector: string) => object | null } } = { body, activeElement: body };
    vi.stubGlobal("document", doc);
    expect(app.actions.commands().find((c) => c.id === "tree.open")!.when!()).toBe(false);
    doc.activeElement = button;
    expect(app.actions.commands().find((c) => c.id === "tree.open")!.when!()).toBe(false);
  });
});
