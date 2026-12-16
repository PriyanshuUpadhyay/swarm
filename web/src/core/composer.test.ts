import { describe, expect, it, vi } from "vitest";
import { type Agent, Api, type RowFrame, type RowPage } from "./api";
import { App } from "./app";
import { chair, session } from "./chat-fixtures";
import { harness, settle, user } from "./composer-harness";
import { agentInput, canBranch, MISSING_ADAPTER, sendKeyOf, sends, submission, usageLabel } from "./composer";

const waitingPrompt = { id: "prompt-hash", question: "Do you want to proceed?", choices: ["Yes", "No"] };

describe("send key", () => {
  const press = (mods: Partial<Record<"metaKey" | "shiftKey" | "altKey" | "ctrlKey", boolean>> = {}) => ({ metaKey: false, shiftKey: false, altKey: false, ctrlKey: false, ...mods });

  it("sends on ⌘Return by default, and on a bare Return only when the setting says so", () => {
    expect(sendKeyOf(undefined)).toBe("commandReturn");
    expect(sendKeyOf({ sendKey: "return" })).toBe("return");
    expect(sends(press({ metaKey: true }), "commandReturn")).toBe(true);
    expect(sends(press(), "commandReturn")).toBe(false);
    expect(sends(press({ metaKey: true, shiftKey: true }), "commandReturn")).toBe(false);
    expect(sends(press(), "return")).toBe(true);
    expect(sends(press({ shiftKey: true }), "return")).toBe(false);
    expect(sends(press({ metaKey: true }), "return")).toBe(false);
  });
});

describe("submission", () => {
  it("drops control characters that a CLI reads as keys, and turns CR into LF", () => {
    expect(submission("stop\x1b here\r\nnext\rlast\tend\x7f")).toBe("stop here\nnext\nlast\tend");
  });

  it("adds a space after a last word a CLI popup would take Enter for", () => {
    expect(submission("/clear")).toBe("/clear ");
    expect(submission("read @src/main.rs")).toBe("read @src/main.rs ");
    expect(submission("use $skill")).toBe("use $skill ");
    expect(submission("note:")).toBe("note: ");
    expect(submission("a path\\")).toBe("a path\\ ");
    expect(submission("plain words")).toBe("plain words");
  });
});

describe("chair input", () => {
  it("names why the composer cannot send", () => {
    const noAdapter = agentInput(session({ adapter: null }), [chair()]).disabled;
    const noPane = agentInput(session(), []).disabled;
    const closed = agentInput(session(), [chair({ alive: false })]);
    const asking = agentInput(session(), [chair({ state: "blocked", prompt: waitingPrompt })]);
    const askingInPane = agentInput(session(), [chair({ state: "blocked" })]).disabled;
    const reasons = [noAdapter, noPane, closed.disabled, asking.disabled];
    expect(noAdapter).toBe(MISSING_ADAPTER);
    // A blocked agent's card is above the box, or comes with the next listing, so both say the same.
    expect(askingInPane).toBe(asking.disabled);
    for (const reason of reasons) expect(reason).toBeTruthy();
    expect(new Set(reasons).size).toBe(reasons.length);
    expect(closed.unreachable).toBe(true);
    expect(asking.unreachable).toBe(false);
    expect(asking.prompt).toEqual(waitingPrompt);
  });

  it("works while its turn or a background task runs, and not once its pane closes", () => {
    const works = (extra: Parameters<typeof chair>[0], adapter?: null) => agentInput(session(adapter === null ? { adapter } : {}), [chair(extra)]).works;
    expect(works({ state: "working" })).toBe(true);
    expect(works({ state: "done", background: 1 })).toBe(true);
    expect(works({ state: "working" }, null)).toBe(true);
    expect(works({ state: "working", alive: false })).toBe(false);
    expect(agentInput(session(), []).works).toBe(false);
  });

  it("offers Branch only on an idle chair of a CLI that can branch", () => {
    const input = (extra: Parameters<typeof chair>[0]) => agentInput(session(), [chair({ provider: "claude", state: "done", ...extra })]);
    expect(canBranch(input({}))).toBe(true);
    expect(canBranch(input({ provider: "pi" }))).toBe(true);
    expect(canBranch(input({ provider: "codex" }))).toBe(false);
    expect(canBranch(input({ state: "working" }))).toBe(false);
    expect(canBranch(agentInput(session(), [chair({ provider: "claude" }), chair({ id: "coder", provider: "claude" })], "coder"))).toBe(false);
  });

  it("offers Resume only for an ended chair with a session id", () => {
    const ended = [chair({ alive: false, pane: null })];
    expect(agentInput(session({ chair_id: "id" }), ended).resumable).toBe(true);
    expect(agentInput(session({ chair_id: "id", adapter: null, chair_provider: "codex" }), []).resumable).toBe(true);
    expect(agentInput(session(), ended).resumable).toBe(false);
    expect(agentInput(session({ chair_id: "id", chair_provider: "pi" }), [chair({ alive: false, provider: "pi" })]).resumable).toBe(true);
    expect(agentInput(session({ chair_id: "id" }), [chair()]).resumable).toBe(false);
    expect(agentInput(session({ chair_id: "id" }), ended, "coder").resumable).toBe(false);
  });

  it("pulls back only Claude in tmux, and reads running from the chair state", () => {
    expect(agentInput(session(), [chair({ state: "working" })])).toMatchObject({ disabled: null, running: true, pullBack: true });
    expect(agentInput(session({ adapter: "gone" }), [chair()]).pullBack).toBe(false);
    expect(agentInput(session({ chair_provider: "codex" }), [chair()]).pullBack).toBe(false);
  });

  it("shows the context left, else the token count", () => {
    expect(usageLabel(null)).toBe("Context");
    expect(usageLabel({ context: { context_tokens: 41_200 }, remaining_percent: 79 })).toBe("Context 79% left");
    expect(usageLabel({ context: { context_tokens: 41_200 } })).toBe("Context 41K");
  });
});

describe("draft skill picks", () => {
  it("keeps each chat's picks with its draft across a switch and a reload", () => {
    const saved = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (key: string) => saved.get(key) ?? null,
      setItem: (key: string, value: string) => saved.set(key, value),
      removeItem: (key: string) => saved.delete(key),
    });
    try {
      const { app } = harness();
      const picks = [{ start: 4, insert: "/skill:plan" }];
      app.composing.editDraft("pi", "fix /skill:plan now", picks);
      app.composing.editDraft("other", "plain words");
      expect(app.composing.draftPicks("other")).toEqual([]);
      expect(app.composing.draftPicks("pi")).toEqual(picks);
      const reloaded = harness().app;
      expect(reloaded.composing.draft("pi")).toBe("fix /skill:plan now");
      expect(reloaded.composing.draftPicks("pi")).toEqual(picks);
      reloaded.composing.editDraft("pi", "fix /skill:plans now");
      expect(reloaded.composing.draftPicks("pi")).toEqual([]);
      expect(harness().app.composing.draftPicks("pi")).toEqual([]);
      reloaded.composing.editDraft("pi", "fix /skill:plan now", picks);
      reloaded.composing.editDraft("pi", "");
      expect(harness().app.composing.draftPicks("pi")).toEqual([]);
      saved.set("composer.draft.legacy", "typed /skill:plan");
      saved.set("composer.skills.legacy", "invalid json");
      expect(harness().app.composing.draft("legacy")).toBe("typed /skill:plan");
      expect(harness().app.composing.draftPicks("legacy")).toEqual([]);
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

describe("chat actions", () => {
  it("keeps picked text on failure, clears it after Retry, and protects a later edit", async () => {
    let refuse = true;
    const { app, posts, snapshot } = harness(() => refuse ? "send failed" : null);
    snapshot();
    app.navigation.openChat("chat");
    await settle();
    const text = "fix /skill:plan now";
    const picks = [{ start: 4, insert: "/skill:plan" }];
    app.composing.editDraft("chat", text, picks);
    expect(await app.composing.send("chat", "/skill:plan fix now", text)).toBe(false);
    expect(app.composing.draftPicks("chat")).toEqual(picks);
    refuse = false;
    app.state.chair.composer!.state.banner!.retry();
    await settle();
    expect(posts.at(-1)!.body.text).toBe("/skill:plan fix now");
    expect(app.composing.draft("chat")).toBe("");
    expect(app.composing.draftPicks("chat")).toEqual([]);
    app.composing.editDraft("chat", "a later draft");
    await app.composing.send("chat", "/skill:plan fix now", text);
    expect(app.composing.draft("chat")).toBe("a later draft");
  });

  it("sends the cleaned text, then clears the draft only if it still holds that text", async () => {
    const { app, posts, snapshot } = harness();
    snapshot();
    app.navigation.openChat("chat");
    await settle();
    app.composing.editDraft("chat", "/clear");
    await app.composing.send("chat", "/clear");
    expect(posts).toEqual([{ path: "/api/chat/send", body: { session: "chat", agent: "chair", text: "/clear " } }]);
    expect(app.composing.draft("chat")).toBe("");
    expect(app.state.chair.composer!.state.draftRev).toBe(1);

    app.composing.editDraft("chat", "typed after the send");
    await app.composing.send("chat", "earlier text");
    expect(app.composing.draft("chat")).toBe("typed after the send");
  });

  it("shows the server's error in the banner, keeps the draft, and sends again only on Retry", async () => {
    let refuse = true;
    const { app, posts, snapshot } = harness(() => (refuse ? "swarm: this chat's pane has closed; start a new chat or switch model" : null));
    snapshot();
    app.navigation.openChat("chat");
    await settle();
    app.composing.editDraft("chat", "hello there");
    await app.composing.send("chat", "hello there");
    const banner = app.state.chair.composer!.state.banner!;
    expect(banner.text).toBe("swarm: this chat's pane has closed; start a new chat or switch model");
    expect(app.composing.draft("chat")).toBe("hello there");
    await settle();
    expect(posts).toHaveLength(1);

    refuse = false;
    banner.retry();
    await settle();
    expect(posts).toHaveLength(2);
    expect(app.state.chair.composer!.state.banner).toBeNull();
    expect(app.composing.draft("chat")).toBe("");
  });

  it("sends a pi text as it is; only the composer moves a skill", async () => {
    const { app, posts, snapshot } = harness();
    snapshot({ provider: "pi" });
    app.navigation.openChat("chat");
    await settle();
    await app.composing.send("chat", "fix /skill:plan now");
    expect(posts).toEqual([{ path: "/api/chat/send", body: { session: "chat", agent: "chair", text: "fix /skill:plan now" } }]);
  });

  it("does not send while the chair asks a question", async () => {
    const { app, posts, snapshot } = harness();
    snapshot({ state: "blocked", prompt: waitingPrompt });
    app.navigation.openChat("chat");
    await settle();
    await app.composing.send("chat", "yes please");
    expect(posts).toEqual([]);
  });

  it("interrupts, and answers with the prompt id and the zero-based choice", async () => {
    const { app, posts, snapshot } = harness();
    snapshot({ state: "blocked", prompt: waitingPrompt });
    app.navigation.openChat("chat");
    await settle();
    await app.composing.interrupt("chat");
    await app.composing.answer("chat", waitingPrompt, 1);
    await app.composing.answer("chat", waitingPrompt, 0);
    expect(posts).toEqual([
      { path: "/api/chat/interrupt", body: { session: "chat", agent: "chair" } },
      { path: "/api/chat/answer", body: { session: "chat", agent: "chair", prompt_id: "prompt-hash", choice: 1 } },
    ]);
    expect(app.state.chair.composer!.state.answering).toEqual({ prompt: "prompt-hash", choice: 1 });
  });

  it("warns once and blocks a second answer to an unconfirmed Codex prompt without offering Retry", async () => {
    const error = "Answer unconfirmed. Check the chat.";
    const attempts: (RequestInfo | URL)[] = [];
    const notices: string[] = [];
    const app = new App(new Api("test", (path) => {
      attempts.push(path);
      return Promise.resolve(Response.json({ error, sendUnconfirmed: true }, { status: 409 }));
    }));
    app.notice = (text) => notices.push(text);
    app.composing.setDraft("chat", "Still typing");

    await app.composing.answer("chat", waitingPrompt, 1);
    await app.composing.answer("chat", waitingPrompt, 0);
    expect.soft(attempts).toEqual(["/api/chat/answer"]);
    expect.soft(notices).toEqual([error]);
    expect.soft(app.composing.input("chat").banner).toBeNull();
    expect(app.composing.draft("chat")).toBe("Still typing");
  });

  it("shows a Codex send only when the log has it, because Codex shows no queue that swarm reads", async () => {
    const { app, snapshot } = harness();
    snapshot();
    app.streaming.applySnapshot({
      version: 2,
      sessions: [session({ chair_provider: "codex" })],
      agents: { chat: [chair({ state: "working" })] },
    });
    app.navigation.openChat("chat");
    await settle();
    await app.composing.send("chat", "also check the docs");
    expect(app.state.chair.lines.map((l) => [l.row.kind, l.row.text])).toEqual([["user", "hello"]]);
  });

  it("shows pi's queue as its screen lists it, and nothing once the screen lists none", async () => {
    const { app, snapshot } = harness();
    const pi = (agent: Partial<Agent>) =>
      app.streaming.applySnapshot({
        version: 2,
        sessions: [session({ chair_provider: "pi" })],
        agents: { chat: [chair(agent)] },
      });
    snapshot();
    // The incident: /compact runs, and pi holds the note typed during it.
    pi({ state: "working" });
    app.navigation.openChat("chat");
    await settle();
    await app.composing.send("chat", "/compact");
    await app.composing.send("chat", "note typed during compaction");
    const lines = () => app.state.chair.lines.map((l) => [l.row.kind, l.row.text, l.row.detail]);
    expect(lines()).toEqual([["user", "hello", undefined]]);
    pi({ state: "working", queue: [{ mode: "steering", text: "note typed during compaction", id: "queue-0", detail: "Steering", images: [] }] });
    app.navigation.openChat("chat");
    expect(lines()).toEqual([
      ["user", "hello", undefined],
      ["queued", "note typed during compaction", "Steering"],
    ]);
    expect(app.state.chair.composer!.queued).toBe(1);
    // pi took the note straight after the compaction, with no idle pane between.
    pi({ state: "working", queue: [] });
    app.navigation.openChat("chat");
    expect(lines()).toEqual([["user", "hello", undefined]]);
    expect(app.state.chair.composer!.queued).toBe(0);
  });

  it("keeps Claude's /compact out of the transcript until Claude logs it", async () => {
    const { app, snapshot } = harness();
    snapshot();
    app.streaming.applySnapshot({
      version: 2,
      sessions: [session({ chair_provider: "claude" })],
      agents: { chat: [chair({ state: "working" })] },
    });
    app.navigation.openChat("chat");
    await settle();
    await app.composing.send("chat", "/compact");
    expect(app.state.chair.lines.map((l) => [l.row.kind, l.row.text])).toEqual([["user", "hello"]]);
  });
});

describe("usage from the rows stream", () => {
  it("takes a frame's usage, keeps it when a frame has none, and clears it on null", async () => {
    const api = { rows: async (): Promise<RowPage> => ({ page: { start_offset: 0, end_offset: 10 }, rows: [user("hello", "hello", 1)], usage: null }) } as unknown as Api;
    const app = new App(api);
    app.streaming.applySnapshot({ version: 1, sessions: [session()], agents: { chat: [chair()] } });
    app.navigation.openChat("chat");
    await settle();
    const frame = (extra: Partial<RowFrame>) => {
      app.pending.set("chat:chair", [{ key: "chat:chair", end_offset: 20, ...extra }]);
      app.streaming.flush();
    };
    frame({ usage: { context: { context_tokens: 41_200 }, remaining_percent: 20 } });
    expect(usageLabel(app.state.chair.composer!.usage)).toBe("Context 20% left");
    frame({ upsert: [user("more", "more", 15)] });
    expect(usageLabel(app.state.chair.composer!.usage)).toBe("Context 20% left");
    frame({ usage: null });
    expect(usageLabel(app.state.chair.composer!.usage)).toBe("Context");
  });
});
