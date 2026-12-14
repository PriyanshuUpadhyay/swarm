import { afterEach, describe, expect, it, vi } from "vitest";
import { Api, ApiError, type Session, type Snapshot } from "./api";
import { App } from "./app";
import { DRAFT_PREFIX, PICKS_PREFIX } from "./app-types";
import { session } from "./chat-fixtures";
import { Lifecycle } from "./lifecycle";
import { STORE_KEY as NOTES_STORE } from "./notes";

/** An App stand-in that records what Lifecycle asks of it. `post` answers by path. */
function fakeApp(post: (path: string, body: Record<string, unknown>) => Promise<unknown>, agents: { id: string; alive: boolean; state?: string }[] = [], importable: { id: string; workspace: string }[] = []) {
  const calls: string[] = [];
  const app = {
    draft: { snapshot: null },
    api: {
      post: (path: string, body: Record<string, unknown>) => {
        calls.push(`${path} ${JSON.stringify(body)}`);
        return post(path, body);
      },
      action: async (path: string, body: Record<string, unknown>) => void calls.push(`${path} ${JSON.stringify(body)}`),
      get: async () => ({ chats: importable }),
    },
    navigation: {
      choose: async (op: Record<string, unknown>) => (calls.push(`choose ${JSON.stringify(op)}`), true),
      rememberArchived: () => {},
      refreshSnapshot: async () => {},
      openChat: (session: string) => calls.push(`open ${session}`),
      chatTitle: () => "Fix the sidebar",
      leaveChat: (session: string) => calls.push(`leave ${session}`),
      leaveWorkspace: () => {},
    },
    notice: (text: string) => calls.push(`notice ${text}`),
    listsChat: (session: string) => !importable.some((c) => c.id === session),
    agentsOf: () => ({ info: { id: "chat-1", chair_id: null }, agents }),
  };
  return { life: new Lifecycle(app as unknown as App), calls, app };
}

describe("reopen", () => {
  it("imports a reopened chat from another adapter, so the sidebar lists it again", async () => {
    const { life, calls } = fakeApp(async () => ({}), [], [{ id: "other", workspace: "/w" }]);
    await life.reopen("other");
    expect(calls).toEqual(['/api/sessions/unarchive {"ids":["other"]}', 'choose {"op":"import_chat","workspace":"/w","chat":"other"}', "open other"]);
    const own = fakeApp(async () => ({}));
    await own.life.reopen("own");
    expect(own.calls).toEqual(['/api/sessions/unarchive {"ids":["own"]}', "open own"]);
  });
});

describe("chats", () => {
  it("ends a chat with no live agent at once, and asks first when agents run, children before the chair", async () => {
    const quiet = fakeApp(async () => ({}), [{ id: "orchestrator", alive: false }]);
    quiet.life.endChat("chat-1", true);
    await new Promise((r) => setTimeout(r));
    expect(quiet.life.dialog("confirm")).toBeNull();
    expect(quiet.calls).toContain('/api/sessions/archive {"ids":["chat-1"]}');

    // A chair whose turn is over has an open pane but is not working.
    const idle = fakeApp(async () => ({}), [{ id: "orchestrator", alive: true, state: "done" }]);
    idle.life.endChat("chat-1", true);
    expect(idle.life.dialog("confirm")).toMatchObject({ body: "Archiving closes its agent. The chat moves to Archived." });

    const busy = fakeApp(async () => ({}), [{ id: "orchestrator", alive: true, state: "working" }, { id: "reviewer", alive: true, state: "blocked" }]);
    busy.life.endChat("chat-1", false);
    expect(busy.life.dialog("confirm")).toMatchObject({ title: "End “Fix the sidebar”?", body: "2 agents still working. Ending stops them.", action: "End Chat" });
    expect(await busy.life.confirmed()).toBeNull();
    expect(busy.calls.filter((c) => c.startsWith("/api/agent/close"))).toEqual([
      '/api/agent/close {"session":"chat-1","agent":"reviewer"}',
      '/api/agent/close {"session":"chat-1","agent":"chair"}',
    ]);

    // A group of chats asks once, and archives them in one call.
    const group = fakeApp(async () => ({}), [{ id: "orchestrator", alive: true, state: "done" }]);
    group.life.endChats(["chat-1", "chat-2"], true);
    expect(group.life.dialog("confirm")).toMatchObject({ title: "Archive 2 chats?", body: "Archiving closes their agents. The chats move to Archived.", action: "Archive 2 Chats" });
    expect(await group.life.confirmed()).toBeNull();
    expect(group.calls).toContain('/api/sessions/archive {"ids":["chat-1","chat-2"]}');
    expect(group.calls.filter((c) => c.startsWith("leave"))).toEqual(["leave chat-1", "leave chat-2"]);
  });

  function endedWithoutTurn(provider: string) {
    const app = new App(new Api("test"));
    const ended = session({
      id: "ended", cwd: "/work", created_at: 1, chair_provider: provider,
      chair_id: provider === "codex" ? null : "native", chair_log: null, workspace: null,
    });
    app.draft.snapshot = { version: 1, agents: {}, sessions: [ended] };
    const post = vi.spyOn(app.api, "post").mockResolvedValue({ session: "new" });
    vi.spyOn(app.navigation, "refreshSnapshot").mockResolvedValue(undefined);
    return { app, post };
  }

  it.each([
    ["codex", "claude", "sonnet"],
    ["claude", "codex", "gpt-test"],
    ["pi", "claude", "sonnet"],
  ])("starts the picked CLI without history for an ended %s chat with no turn", async (source, provider, model) => {
    const { app, post } = endedWithoutTurn(source);
    app.life.pickRun("ended", { provider, model, effort: null, account: null });
    await app.life.resumeChat("ended");

    expect(post).toHaveBeenCalledWith("/api/chat/continue", expect.objectContaining({
      old_session: "ended", provider, model, carry: "clean",
    }));
  });

  it.each(["codex", "claude", "pi"])("links a same-CLI session when an ended %s chat has no turn", async (provider) => {
    const { app, post } = endedWithoutTurn(provider);
    await app.life.resumeChat("ended");
    expect(post).toHaveBeenCalledWith("/api/chat/continue", expect.objectContaining({ old_session: "ended", provider, carry: "clean" }));
  });

  it("drops an ended pick when the chair returns in another window", () => {
    const { life } = fakeApp(async () => ({}));
    const app = (life as unknown as { app: App }).app;
    const snap = { version: 1, sessions: [{ id: "chat-1" } as Session], agents: {} };
    app.draft.snapshot = snap;
    let unreachable = true;
    Object.assign(app, { composing: { chair: () => ({ provider: "claude", unreachable }) } });
    const run = { provider: "claude", model: "sonnet", effort: null, account: null };
    life.pickRun("chat-1", run);
    expect(life.state.endedRun?.["chat-1"]).toEqual(run);
    unreachable = false;
    life.reconcileRunPicks(snap);
    expect(life.state.endedRun?.["chat-1"]).toBeUndefined();
  });

  it("marks a refused switch as cancelled only for the server's cancel text", async () => {
    const cancelled = fakeApp(async () => {
      throw new ApiError(409, "model switch cancelled");
    });
    await cancelled.life.switchModel("chat-1", "codex", "gpt-5", null);
    expect(cancelled.life.state.handoffs["chat-1"]).toMatchObject({ old: "chat-1", phase: "cancelled", canCancel: false, error: null, carry: "file" });

    const failed = fakeApp(async () => {
      throw new ApiError(409, "Wait for the current reply to finish, or stop it before switching model.");
    });
    await failed.life.switchModel("chat-1", "codex", "gpt-5", null);
    expect(failed.life.state.handoffs["chat-1"]?.phase).toBe("failed");
    expect(failed.life.state.handoffs["chat-1"]?.error).toContain("Wait for the current reply");
  });

  it("keeps the popover and its picks on a resume the server refuses before the pane closes", async () => {
    const app = fakeApp(async () => {
      throw new ApiError(409, "swarm: --effort bogus is not a level of this CLI");
    });
    app.life.openSwitchModel("chat-1");
    await app.life.switchModel("chat-1", "claude", "sonnet", null, "bogus", "resume");
    expect(app.life.state.switchModel).toBe("chat-1");
    expect(app.life.state.handoffs["chat-1"]?.error).toContain("not a level");
    expect(app.calls.filter((c) => c.startsWith("notice"))).toEqual([]);
  });

  it("closes a resume's popover when its pane closes, so the ended-chat dialog never opens", () => {
    const { life } = fakeApp(() => new Promise(() => {}));
    life.openSwitchModel("chat-1");
    void life.switchModel("chat-1", "claude", "sonnet", null, null, "resume");
    life.onHandoff({ old_session: "chat-1", attempt: life.state.handoffs["chat-1"].attempt, phase: "starting", canCancel: false });
    expect(life.state.switchModel).toBeNull();
  });

  it("runs a switch in each chat at once, and Cancel stops only its own", async () => {
    const { life, calls } = fakeApp(() => new Promise(() => {}));
    void life.switchModel("chat-1", "codex", "gpt-5", null);
    void life.switchModel("chat-2", "claude", "sonnet", null, null, "resume");
    expect(calls.filter((c) => c.startsWith("/api/chat/continue"))).toHaveLength(2);
    // A second switch in the same chat waits for the first.
    void life.switchModel("chat-1", "codex", "gpt-5", null);
    expect(calls.filter((c) => c.startsWith("/api/chat/continue"))).toHaveLength(2);
    void life.cancelSwitch("chat-2");
    expect(calls.at(-1)).toBe("/api/chat/continue/cancel " + JSON.stringify({ old_session: "chat-2", attempt: life.state.handoffs["chat-2"].attempt }));
    expect(life.state.handoffs["chat-1"]?.phase).toBe("preparing");
  });

  it("reports a failed switch of a chat whose popover is not open, and does not move to it", async () => {
    let fail: (e: Error) => void = () => {};
    const { life, calls } = fakeApp(() => new Promise((_, reject) => (fail = reject)));
    const run = life.switchModel("chat-1", "codex", "gpt-5", null, null, "resume");
    life.openSwitchModel("chat-2");
    fail(new ApiError(409, "swarm: no session id to resume"));
    await run;
    expect(calls).toContain("notice swarm: no session id to resume");
    expect(life.state.switchModel).toBe("chat-2");
  });

  it("stays on the chat the owner moved to when a resume ends", async () => {
    const app = new App(new Api("test"));
    vi.spyOn(app.api, "post").mockResolvedValue({ session: "chat-1" });
    // The owner opens chat-2 while the list reloads, after the server answered.
    vi.spyOn(app.navigation, "refreshSnapshot").mockImplementation(async () => void (app.draft.openId = "chat-2"));
    app.draft.openId = "chat-1";

    expect(await app.life.switchModel("chat-1", "claude", "sonnet", null, null, "resume")).toBe(true);
    expect(app.draft.openId).toBe("chat-2");
  });

  it("opens the continued chat behind Flow without returning to the old chat on Back", async () => {
    const app = new App(new Api("test"));
    app.draft.snapshot = { version: 1, agents: {}, sessions: [session({ id: "old" }), session({ id: "next" })] };
    app.restored = true;
    app.draft.openId = "old";
    let done!: (value: { session: string }) => void;
    vi.spyOn(app.api, "post").mockImplementation(() => new Promise((resolve) => { done = resolve; }));
    vi.spyOn(app.navigation, "refreshSnapshot").mockResolvedValue(undefined);

    const handoff = app.life.switchModel("old", "codex", "gpt-5", null);
    app.navigation.showFlow();
    done({ session: "next" });
    expect(await handoff).toBe(true);
    expect(app.draft.surface).toBe("flow");
    expect(app.draft.openId).toBe("next");

    app.navigation.followHistory("/chat/old");
    expect(app.draft.surface).toBe("chats");
    expect(app.draft.openId).toBe("next");
  });

  it("records the carry, so the progress lists only the steps that run", () => {
    const { life } = fakeApp(() => new Promise(() => {}));
    void life.switchModel("chat-1", "codex", "gpt-5", null, null, "clean");
    expect(life.state.handoffs["chat-1"]?.carry).toBe("clean");
  });

  it("sends the carry and effort of a switch", async () => {
    const post = vi.fn(async () => ({ session: "chat-1" }));
    const { life } = fakeApp(post);
    const pending = life.switchModel("chat-1", "pi", "anthropic/claude-sonnet-5-5", null, "high", "resume");
    const { attempt } = life.state.handoffs["chat-1"];
    await pending;
    expect(post).toHaveBeenCalledWith("/api/chat/continue", {
      old_session: "chat-1", attempt, provider: "pi", model: "anthropic/claude-sonnet-5-5", carry: "resume", effort: "high",
    });
  });

  it("explains automatic fallback and follows only the open chat", async () => {
    const { life, calls, app } = fakeApp(() => Promise.resolve({}));
    Object.assign(app.draft, { openId: "chat-1" });
    const fallback = "AGY quota exhausted. Switched to Pi.";
    life.onHandoff({ old_session: "chat-2", session: "other", fallback });
    expect(calls).not.toContain("open other");
    life.onHandoff({ old_session: "chat-1", session: "next", fallback });
    await Promise.resolve();
    expect(calls).toContain(`notice ${fallback}`);
    expect(calls).toContain("open next");
  });

  it("follows handoff frames for its own chat until a final phase", () => {
    const { life } = fakeApp(() => new Promise(() => {}));
    void life.switchModel("chat-1", "codex", "gpt-5", null, null, "summary");
    const { attempt } = life.state.handoffs["chat-1"];
    life.onHandoff({ attempt, old_session: "other-chat", phase: "starting", canCancel: false });
    life.onHandoff({ attempt, old_session: "chat-1", phase: "summarizing", canCancel: true });
    expect(life.state.handoffs["chat-1"]).toEqual({ attempt, old: "chat-1", phase: "summarizing", canCancel: true, error: null, carry: "summary" });
    life.onHandoff({ attempt, old_session: "chat-1", phase: "cancelled", canCancel: false });
    life.onHandoff({ attempt, old_session: "chat-1", phase: "starting", canCancel: false });
    expect(life.state.handoffs["chat-1"]?.phase).toBe("cancelled");
  });
});

describe("automatic starts", () => {
  it("posts the start at once when the default model list has not loaded", async () => {
    const requests: string[] = [];
    const app = new App(new Api("test", async (request) => {
      const path = String(request);
      requests.push(path);
      return Response.json(path === "/api/chat/new" ? { start: "pending" } : { models: [] });
    }));
    app.draft.tree = {
      version: 1, revision: "test", view: "workspaces", sections: [], selectedRow: null,
      chats: [], projects: [], workspaces: {},
      archivedStatus: null, choicesError: null, prefs: { newChatModel: { provider: "agy", model: "model-a" } },
    };

    const start = app.newChat.start("/work", "", { kind: "here" }, { run: null });
    expect(requests).toEqual(["/api/chat/new"]);
    expect(await start).toBe(true);
  });
});

describe("linked chat draft and notes", () => {
  const linkedSession = (id: string, continuation_of?: string) => session({
    id, continuation_of, cwd: "/work", created_at: 1, adapter: null, workspace: null,
  });
  const linked: Snapshot = {
    version: 1, agents: {}, sessions: [linkedSession("root"), linkedSession("leaf", "root")],
  };

  let blocked = false;
  function mockStorage() {
    blocked = false;
    const store = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (key: string) => store.get(key) ?? null,
      setItem: (key: string, value: string) => {
        if (blocked) throw new Error("storage full");
        store.set(key, value);
      },
      removeItem: (key: string) => store.delete(key),
    });
  }

  afterEach(() => vi.unstubAllGlobals());

  it("does not append the original draft again after a failed move, an edit, and reload", () => {
    mockStorage();
    const tab = new App(new Api("test"));
    tab.composing.editDraft("root", "Earlier draft");
    tab.composing.editDraft("leaf", "Later draft");
    blocked = true;
    tab.streaming.applySnapshot(linked);
    expect(tab.composing.draft("leaf")).toBe("Earlier draft\n\nLater draft");

    blocked = false;
    tab.composing.editDraft("leaf", "Changed the earlier part\n\nLater draft");
    const reload = new App(new Api("test"));
    reload.streaming.applySnapshot(linked);
    expect(reload.composing.draft("leaf")).toBe("Changed the earlier part\n\nLater draft");
  });

  it("keeps a draft edit made by an older page after the move", () => {
    mockStorage();
    const tab = new App(new Api("test"));
    tab.composing.editDraft("root", "Earlier draft");
    tab.streaming.applySnapshot(linked);

    const picks = [{ start: 0, insert: "/skill:review" }];
    const edited = "/skill:review Draft from the older page";
    localStorage.setItem(DRAFT_PREFIX + "leaf", edited);
    localStorage.setItem(PICKS_PREFIX + "leaf", JSON.stringify(picks));
    const reload = new App(new Api("test"));
    reload.streaming.applySnapshot(linked);
    expect(reload.composing.draft("leaf")).toBe(edited);
    expect(reload.composing.draftPicks("leaf")).toEqual(picks);
  });

  it("does not duplicate an edited note after a failed move and reload", () => {
    mockStorage();
    const tab = new App(new Api("test"));
    tab.notes.add("root", { kind: "reply", rowId: "row-1", quote: "An earlier reply" });
    blocked = true;
    tab.streaming.applySnapshot(linked);
    const [note] = tab.notes.list("leaf");

    blocked = false;
    tab.notes.setText("leaf", note.id, "Edited note");
    const reload = new App(new Api("test"));
    reload.streaming.applySnapshot(linked);
    expect(reload.notes.list("leaf").map((item) => item.text)).toEqual(["Edited note"]);
  });

  it.each(["remove", "add to message"])("does not restore a note after a failed move and %s", (action) => {
    mockStorage();
    const tab = new App(new Api("test"));
    tab.notes.add("root", { kind: "reply", rowId: "row-1", quote: "An earlier reply" });
    blocked = true;
    tab.streaming.applySnapshot(linked);
    const [note] = tab.notes.list("leaf");

    blocked = false;
    if (action === "remove") tab.notes.remove("leaf", note.id);
    else tab.notes.toBox("leaf", "append");
    const reload = new App(new Api("test"));
    reload.streaming.applySnapshot(linked);
    expect(reload.notes.list("leaf")).toEqual([]);
  });

  it("moves notes through a batch of links with one storage write", () => {
    mockStorage();
    const tab = new App(new Api("test"));
    tab.notes.add("root", { kind: "reply", rowId: "row-1", quote: "An earlier reply" });
    const write = vi.spyOn(localStorage, "setItem");
    tab.streaming.applySnapshot({ ...linked, sessions: [...linked.sessions, linkedSession("next", "leaf")] });

    expect(write.mock.calls.filter(([key]) => key === NOTES_STORE)).toHaveLength(1);
    expect(new App(new Api("test")).notes.list("next").map((note) => note.quote)).toEqual(["An earlier reply"]);
  });
});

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

describe("setup script save", () => {
  it("keeps the editor after a refused write and closes it only after success", async () => {
    const { app, life } = fakeApp(async () => ({}));
    life.editSetupScript("/repo", "Repo");
    app.navigation.choose = async () => false;
    expect(await life.saveSetupScript("/repo", "keep this draft")).toBe(false);
    expect(life.dialog("setupScript")?.project).toBe("/repo");
    app.navigation.choose = async () => true;
    expect(await life.saveSetupScript("/repo", "keep this draft")).toBe(true);
    expect(life.dialog("setupScript")).toBeNull();
  });
});
