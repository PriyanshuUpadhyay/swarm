import { describe, expect, it } from "vitest";
import type { ClipboardEvent } from "react";
import { pasteImage, type Draft } from "../react/composer-image";
import { AppActions } from "./app-actions";
import type { App } from "./app";
import { NewChat } from "./new-chat";
import type { TreeView } from "./nav";

import { folderFacts } from "./nav-fixtures";

const tree = {
  revision: "rev-1",
  sections: [],
  projects: [{ path: "/hub", title: "hub", folder: false }, { path: "/notes", title: "notes", folder: true }],
  workspaces: { "/hub/wt/main": folderFacts("/hub", "main", { startsChatWorktree: true }), "/hub/wt/fix": folderFacts("/hub", "fix"), "/notes": folderFacts("/notes", "notes") },
} as unknown as TreeView;

/** An App stand-in on the hub's fix worktree, with the fields that a test adds. */
const stub = <T extends object>(extra: T) => ({
  navSeq: 1,
  draft: { tree },
  state: { tree, workspace: "/hub/wt/fix", openId: null },
  notice: (_text: string) => {},
  composing: { draft: () => "", setDraft: () => {}, replaceDraft: () => {}, chair: () => ({ unreachable: false, disabled: null }) },
  ...extra,
});

const chatsFor = (extra: object) => new NewChat(stub(extra) as unknown as App);

describe("new chat composer", () => {
  it("posts the prompt, place and run, shows the steps, then opens the chat, sends queued text, and keeps the draft in the composer", async () => {
    // A frame can beat the POST reply, queued messages auto-send, and an unsubmitted draft stays in the composer.
    const calls: string[] = [];

    const chats = chatsFor({
      notice: (text: string) => calls.push(`notice ${text}`),
      api: {
        post: (path: string, body: unknown) => {
          calls.push(`${path} ${JSON.stringify(body)}`);
          return Promise.resolve({ start: "s1" });
        },
        action: (path: string, body: { text: string }) => {
          calls.push(`${path} ${JSON.stringify(body)}`);
          return Promise.resolve();
        },
      },
      actions: { openNew: (session: string, shouldOpen: () => boolean) => {
        calls.push(`open ${session} ${shouldOpen()}`);
        return Promise.resolve(true);
      } },
      composing: {
        chair: () => ({ disabled: null }),
        draft: () => "",
        setDraft: (session: string, text: string) => void calls.push(`draft ${session} ${text}`),
        replaceDraft: (session: string, text: string) => void calls.push(`draft ${session} ${text}`),
      },
    });

    chats.open();
    expect(chats.state.composer).toMatchObject({ cwd: "/hub/wt/main", place: { kind: "new" } });

    const run = { provider: "codex", model: "gpt-5", effort: "high", account: null };
    const posted = chats.start("/hub/wt/main", "Fix the flaky smoke test\n", { kind: "new" }, { role: "chat", run }, { composer: true });
    chats.onFrame("chat-start", { start: "s1", step: "worktree", words: "Make the worktree", state: "running" });
    await posted;
    expect(calls[0]).toBe('/api/chat/new {"cwd":"/hub/wt/main","role":"chat","prompt":"Fix the flaky smoke test","place":{"kind":"new"},"provider":"codex","model":"gpt-5","effort":"high"}');
    expect(chats.state.composer).toBeNull();
    expect(chats.shown()).toMatchObject({ id: "s1", title: "Fix the flaky smoke test", from: "/hub/wt/fix" });

    expect(chats.shown()?.steps).toEqual([{ step: "worktree", words: "Make the worktree", state: "running", error: null }]);
    chats.onFrame("chat-start", { start: "s1", step: "worktree", state: "completed", workspace: "/hub/wt/fix-flaky-smoke-test", branch: "swarm/fix-flaky-smoke-test" });
    chats.onFrame("setup", { workspace: "/hub/wt/fix-flaky-smoke-test", state: "running" });
    chats.onFrame("setup", { workspace: "/hub/wt/fix-flaky-smoke-test", state: "output", text: "npm ci\n" });
    chats.setDraft("s1", "Also run the e2e suite");
    chats.queue("s1");
    chats.setDraft("s1", "Then the docs");
    expect(chats.shown()).toMatchObject({ branch: "swarm/fix-flaky-smoke-test", steps: [{ step: "worktree", state: "completed" }], setup: { output: "npm ci\n" } });

    await chats.onFrame("chat-start", { start: "s1", step: "done", state: "completed", session: "chat-9" });
    expect(chats.state.starts).toEqual({});
    expect(calls.slice(1)).toEqual([
      "open chat-9 true",
      "draft chat-9 Then the docs",
      '/api/chat/send {"session":"chat-9","agent":"chair","text":"Also run the e2e suite"}',
    ]);
  });

  it("ends the start's wait after 10 s and keeps the composer, since the server may still start it", async () => {
    const notices: string[] = [];
    let signal: AbortSignal | undefined;

    const app = stub({
      notice: (text: string) => notices.push(text),
      api: {
        post: async (_path: string, _body: unknown, s?: AbortSignal) => {
          signal = s;
          throw new DOMException("timed out", "TimeoutError");
        },
      },
    });
    const chats = new NewChat(app as unknown as App);
    chats.open();

    expect(await chats.start("/hub/wt/main", "Fix it", { kind: "new" }, { role: "chat", run: null })).toBe(false);
    expect(signal).toBeInstanceOf(AbortSignal);
    expect(notices).toEqual(["The server did not answer in 10 s. Check the sidebar for the chat before you press ⌘Enter again."]);
    expect(chats.state.composer).not.toBeNull();
  });

  it("puts a first prompt whose send failed in the chat's text box, and sends nothing after it", async () => {
    const calls: string[] = [];
    const app = stub({
      notice: (text: string) => calls.push(`notice ${text}`),
      api: { post: async () => ({ start: "s1" }), action: async (path: string) => void calls.push(path) },
      actions: { openNew: (session: string) => {
        calls.push(`open ${session}`);
        return Promise.resolve(true);
      } },
      composing: {
        draft: () => "",
        setDraft: (session: string, text: string) => void calls.push(`draft ${session} ${text}`),
        replaceDraft: (session: string, text: string) => void calls.push(`draft ${session} ${text}`),
      },
    });
    const chats = new NewChat(app as unknown as App);
    await chats.start("/hub/wt/main", "Fix it", { kind: "new" }, { role: "chat", run: null });
    chats.setDraft("s1", "Then the docs");

    chats.onFrame("chat-start", { start: "s1", step: "send", state: "failed", error: "chair is gone" });
    await chats.onFrame("chat-start", { start: "s1", step: "done", state: "completed", session: "chat-9" });
    expect(calls).toEqual(["open chat-9", "draft chat-9 Fix it\n\nThen the docs", "notice Your first prompt did not send: chair is gone. Your text is in the chat's text box."]);
  });

  it.each([false, true])("preserves text typed during the start POST (overlay: %s)", async (overlay) => {
    let resolvePost = (_value: { start: string }) => {};
    const post = new Promise<{ start: string }>((resolve) => { resolvePost = resolve; });
    const app = stub({ api: { post: () => post } });
    const chats = new NewChat(app as unknown as App);
    if (overlay) chats.open();
    chats.typed("Fix it");
    const started = chats.start("/hub/wt/main", "Fix it", { kind: "new" }, { run: null }, { composer: true });
    chats.typed("Fix it\nThen the docs");
    resolvePost({ start: "s1" });
    await started;
    expect(chats.shown()).toMatchObject({ prompt: "Fix it", draft: "Then the docs" });
  });

  it("keeps an image pasted during Start in the opened chat's draft without repeating the first prompt", async () => {
    let accept = (_value: { start: string }) => {};
    let store = (_path: string) => {};
    const post = new Promise<{ start: string }>((resolve) => { accept = resolve; });
    const upload = new Promise<string>((resolve) => { store = resolve; });
    const sent: string[] = [];
    const drafts: string[] = [];
    const app = stub({
      api: { post: () => post, image: () => upload, action: async (_path: string, body: { text: string }) => void sent.push(body.text) },
      actions: { openNew: () => Promise.resolve(true) },
      composing: {
        draft: () => "",
        setDraft: (_session: string, text: string) => void drafts.push(text),
        replaceDraft: (_session: string, text: string) => void drafts.push(text),
      },
    }) as unknown as App;
    const chats = new NewChat(app);
    chats.open();

    let text = "Fix it";
    chats.typed(text);
    let bound: Draft | undefined;
    const draft: Draft = {
      read: () => bound?.read() ?? text,
      change: (next) => {
        if (bound) return bound.change(next);
        text = next;
        chats.typed(next);
      },
    };
    const bindUpload = (next: Draft) => { bound = next; };

    const started = chats.start("/hub/wt/main", text, { kind: "new" }, { run: null }, { composer: true, bindUpload });
    pasteImage({
      clipboardData: { files: [new File(["image"], "screen.png", { type: "image/png" })] },
      currentTarget: { selectionStart: text.length, selectionEnd: text.length },
      preventDefault: () => {},
    } as unknown as ClipboardEvent<HTMLTextAreaElement>, app, draft);
    accept({ start: "s1" });
    await started;

    const done = chats.onFrame("chat-start", { start: "s1", step: "done", state: "completed", session: "chat-9" });
    const path = "/tmp/uploads/12345678-1234-1234-1234-123456789abc.png";
    store(path);
    await done;
    expect({ sent, drafts, unsent: chats.state.unsent }).toEqual({ sent: [], drafts: [path + " "], unsent: "" });
  });

  it("does not leave the selected chat when a pending start gets listed", async () => {
    let resolveTree = () => {};
    const treeRead = new Promise<void>((resolve) => { resolveTree = resolve; });
    const opened: string[] = [];
    const notices: string[] = [];
    let reads = 0;
    let reachable = false;

    const app = stub({
      composing: { chair: () => ({ unreachable: !reachable }) },
      notice: (text: string) => notices.push(text),
      revision: tree.revision,
      api: { post: async () => ({ start: "s1" }) },
      navigation: {
        readListing: () => { reads++; return treeRead; },
        openChat: (id: string) => {
          opened.push(id);
          app.navSeq++;
        },
      },
      listsChat: () => true,
      actions: null as AppActions | null,
    });
    app.actions = new AppActions(app as unknown as App);
    const chats = new NewChat(app as unknown as App);
    await chats.start("/hub/wt/main", "Fix it", { kind: "new" }, { run: null });

    const done = chats.onFrame("chat-start", { start: "s1", step: "done", state: "completed", session: "chat-9" });
    app.navigation.openChat("other");
    reachable = true;
    resolveTree();
    await done;
    expect(notices).toEqual([]);
    expect(reads).toBe(1);
    expect(opened).toEqual(["other"]);
  });

  it("gives a failed start's prompt, queued text and draft to the next composer when it closes", async () => {
    const app = stub({
      api: { post: async () => ({ start: "s1" }) },
    });
    const chats = new NewChat(app as unknown as App);
    await chats.start("/hub/wt/main", "Fix it", { kind: "new" }, { role: "chat", run: null });
    chats.setDraft("s1", "Then the docs");
    chats.queue("s1");
    chats.setDraft("s1", "And the tests");

    await chats.onFrame("chat-start", { start: "s1", step: "done", state: "failed", error: "setup failed" });
    chats.dismiss("s1");
    chats.open();
    expect(chats.composing()?.text).toBe("Fix it\n\nThen the docs\n\nAnd the tests");
  });

  it("starts a failed ⌘T start again with its queued text, and keeps text typed during the POST", async () => {
    const posts: unknown[] = [];
    const app = stub({
      api: { post: async (_path: string, body: unknown) => (posts.push(body), { start: `s${posts.length}` }) },
    });
    const chats = new NewChat(app as unknown as App);
    await chats.start("/hub/wt/fix", "", { kind: "here" }, { role: "chat", run: null });
    chats.setDraft("s1", "Then the docs");
    chats.queue("s1");

    await chats.onFrame("chat-start", { start: "s1", step: "done", state: "failed", error: "" });
    expect(chats.state.starts.s1.error).toBe("The chat did not start.");
    chats.retry("s1");
    chats.typed("Typed meanwhile");
    await new Promise((done) => setTimeout(done));
    expect(chats.state.starts.s2.queued).toEqual(["Then the docs"]);
    expect(chats.state.unsent).toBe("Typed meanwhile");
  });

  it("keeps the open composer and its text when a ⌘T start posts", async () => {
    const app = stub({ api: { post: async () => ({ start: "s1" }) } });
    const chats = new NewChat(app as unknown as App);
    chats.open();
    chats.typed("My long prompt");

    await chats.start("/hub/wt/fix", "", { kind: "here" }, { role: "chat", run: null });
    expect(chats.state.composer?.text).toBe("My long prompt");
  });

  it("opens Edit and retry on the profile and run that the start posted", async () => {
    const app = stub({ api: { post: async () => ({ start: "s1" }) } });
    const chats = new NewChat(app as unknown as App);
    const run = { role: "review", run: { provider: "codex", model: "gpt-5", effort: "high", account: null } };
    await chats.start("/hub/wt/main", "Fix it", { kind: "new" }, run, { composer: true });

    await chats.onFrame("chat-start", { start: "s1", step: "done", state: "failed", error: "setup failed" });
    chats.retry("s1");
    expect(chats.composing()).toMatchObject({ text: "Fix it", run });
  });

  it("gives the next composer both a hidden composer's text and a failed start's prompt", async () => {
    const app = stub({
      api: { post: async () => ({ start: "s1" }) },
    });
    const chats = new NewChat(app as unknown as App);
    await chats.start("/hub/wt/main", "Fix it", { kind: "new" }, { role: "chat", run: null });
    await chats.onFrame("chat-start", { start: "s1", step: "done", state: "failed", error: "setup failed" });
    chats.open();
    chats.typed("Draft one");
    app.navSeq = 2;
    // The page composer on screen now types into `unsent`, not into the hidden one.
    chats.typed("Page text");

    chats.dismiss("s1");
    chats.open();
    expect(chats.composing()?.text).toBe("Page text\n\nFix it\n\nDraft one");
  });

  it("keeps a hidden composer and its text when the page's composer sends", async () => {
    const app = stub({ api: { post: async () => ({ start: "s1" }) } });
    const chats = new NewChat(app as unknown as App);
    chats.open();
    chats.typed("Draft one");
    app.navSeq = 2;
    chats.typed("Fix it");

    await chats.start("/hub/wt/main", "Fix it", { kind: "new" }, { run: null }, { composer: true });
    expect(chats.state.unsent).toBe("");
    chats.open();
    expect(chats.composing()?.text).toBe("Draft one");
  });

  it("keeps the start on screen until its chat opens, and carries text typed meanwhile into the composer", async () => {
    const calls: string[] = [];
    const app = stub({
      api: { post: async () => ({ start: "s1" }), action: async (_path: string, body: { text: string }) => void calls.push(`send ${body.text}`) },
      actions: {
        openNew: () => {
          calls.push(`start shown ${chats.shown()?.id}`);
          chats.setDraft("s1", "Typed while it opens");
          return Promise.resolve(true);
        },
      },
      composing: {
        draft: () => "",
        setDraft: (session: string, text: string) => void calls.push(`draft ${session} ${text}`),
        replaceDraft: (session: string, text: string) => void calls.push(`draft ${session} ${text}`),
      },
    });
    const chats = new NewChat(app as unknown as App);
    await chats.start("/hub/wt/main", "Fix it", { kind: "new" }, { run: null });

    await chats.onFrame("chat-start", { start: "s1", step: "done", state: "completed", session: "chat-9" });
    expect(calls).toEqual(["start shown s1", "draft chat-9 Typed while it opens"]);
    expect(chats.state.starts).toEqual({});
  });

  it("waits for an image upload in the start's box, so the composer gets its path, not the marker", async () => {
    const drafts: string[] = [];
    const app = stub({
      api: { post: async () => ({ start: "s1" }), action: async () => {} },
      actions: { openNew: () => Promise.resolve(true) },
      composing: {
        draft: () => "",
        setDraft: (_session: string, text: string) => void drafts.push(text),
        replaceDraft: (_session: string, text: string) => void drafts.push(text),
      },
    });
    const chats = new NewChat(app as unknown as App);
    await chats.start("/hub/wt/main", "Fix it", { kind: "new" }, { run: null });
    chats.setDraft("s1", "See [[Uploading image a]] ");

    const opened = chats.onFrame("chat-start", { start: "s1", step: "done", state: "completed", session: "chat-9" });
    await new Promise((r) => setTimeout(r, 0));
    expect(drafts).toEqual([]);
    chats.setDraft("s1", "See /tmp/uploads/a.png ");
    await opened;
    expect(drafts).toEqual(["See /tmp/uploads/a.png "]);
  });

  it("opens a start's chat once when a reconnect reads its done frame again", async () => {
    const sent: string[] = [];
    let release = () => {};
    const app = stub({
      api: { post: async () => ({ start: "s1" }), action: async (_path: string, body: { text: string }) => void sent.push(body.text) },
      actions: { openNew: () => new Promise<boolean>((done) => { release = () => done(true); }) },
    });
    const chats = new NewChat(app as unknown as App);
    await chats.start("/hub/wt/main", "Fix it", { kind: "new" }, { run: null });
    chats.setDraft("s1", "Then the docs");
    chats.queue("s1");

    const done = { start: "s1", step: "done", state: "completed", session: "chat-9" };
    const first = chats.onFrame("chat-start", done);
    const again = chats.onFrame("chat-start", done);
    release();
    await Promise.all([first, again]);
    expect(sent).toEqual(["Then the docs"]);
  });

  it("keeps a hidden composer's text when the page composer's Escape closes it", () => {
    const chats = new NewChat(stub({}) as unknown as App);
    chats.open();
    chats.typed("Draft one");
    (chats as unknown as { app: { navSeq: number } }).app.navSeq = 2;

    chats.close("Page text");
    chats.open();
    expect(chats.composing()?.text).toBe("Page text\n\nDraft one");
  });

  it("does not open the composer on another project for a project with no folder to start in", () => {
    const notices: string[] = [];
    const gone = { path: "/gone", folder: true, title: "gone" };
    const app = stub({ notice: (text: string) => notices.push(text) });
    app.state = { ...app.state, tree: { ...tree, projects: [...tree.projects, gone], workspaces: {
      ...tree.workspaces, "/gone": folderFacts("/gone", "gone", { newChatEnabled: false }),
    } } };
    const chats = new NewChat(app as unknown as App);

    chats.open("/gone");
    expect(chats.state.composer).toBeNull();
    expect(notices).toEqual(["This project has no folder that a new chat can start in."]);
  });
});
