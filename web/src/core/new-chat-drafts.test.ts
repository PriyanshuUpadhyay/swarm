import { describe, expect, it } from "vitest";
import { Api } from "./api";
import { App } from "./app";
import { chair, session } from "./chat-fixtures";
import { chat, section, tree } from "./nav-fixtures";

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json" } });
}

function makeApp(onSend: (text: string) => Response) {
  const notices: string[] = [];
  const sessions = [session({ id: "chat-9", chair_log: null })];
  const fetchImpl: typeof fetch = (input, init) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
    if (url.endsWith("/api/chat/new")) return Promise.resolve(jsonResponse({ start: "s1" }));
    if (url.endsWith("/api/snapshot")) return Promise.resolve(jsonResponse({ version: 2, sessions, agents: { "chat-9": [chair({ state: "blocked" })] } }));
    if (url.startsWith("/api/tree?")) return Promise.resolve(new Response("offline", { status: 503 }));
    if (url.endsWith("/api/choices")) return Promise.resolve(jsonResponse({ revision: "rev-2", version: 2 }));
    if (url.endsWith("/api/chat/send")) {
      const raw = typeof init?.body === "string" ? init.body : "{}";
      const parsed: unknown = JSON.parse(raw);
      const text = typeof parsed === "object" && parsed !== null && "text" in parsed && typeof parsed.text === "string" ? parsed.text : "";
      return Promise.resolve(onSend(text));
    }
    return Promise.resolve(jsonResponse({}));
  };
  const app = new App(new Api("test", fetchImpl));
  app.notice = (text) => notices.push(text);
  app.draft.snapshot = { version: 1, sessions, agents: { "chat-9": [chair({ state: "working" })] } };
  app.draft.tree = tree([section("/work/app", "project", [chat("chat-9", "/work/app")])]);
  app.revision = app.draft.tree.revision;
  return { app, notices };
}

function unconfirmedSend() {
  const attempts: string[] = [];
  const error = "Send unconfirmed. Check the chat.";
  const { app, notices } = makeApp((text) => {
    attempts.push(text);
    return jsonResponse({ error, sendUnconfirmed: true }, 409);
  });
  return { app, notices, attempts, error };
}

describe("unconfirmed chat sends", () => {
  it.each([
    { path: "/api/chat/new", body: { prompt: "Fix it" }, expected: "1" },
    { path: "/api/chat/send", body: { text: "Check tests" }, expected: "1" },
    { path: "https://example.org/api/chat/send", body: { text: "Check tests" }, expected: null },
  ])("scopes the unconfirmed send capability on POST $path", async ({ path, body, expected }) => {
    const headers: (string | null)[] = [];
    const api = new Api("test", (_, init) => {
      headers.push(new Headers(init?.headers).get("X-Swarm-Send-Unconfirmed"));
      return Promise.resolve(jsonResponse({}));
    });
    await api.post(path, body);
    expect(headers).toEqual([expected]);
  });

  it("warns and holds queued text when the first prompt is unconfirmed", async () => {
    const attempts: string[] = [];
    const { app, notices } = makeApp((text) => {
      attempts.push(text);
      return jsonResponse({ ok: true });
    });
    await app.newChat.start("/hub/wt/main", "Fix it", { kind: "new" }, { run: null });
    app.newChat.setDraft("s1", "Then the docs");
    app.newChat.queue("s1");
    app.newChat.setDraft("s1", "Still typing");

    await app.newChat.onFrame("chat-start", { start: "s1", step: "done", state: "completed", session: "chat-9", sendUnconfirmed: true });
    expect(attempts).toEqual([]);
    expect(app.composing.draft("chat-9")).toBe("Then the docs\n\nStill typing");
    expect(notices).toEqual([expect.stringMatching(/unconfirmed|could not confirm/i)]);
  });

  it("stops after an unconfirmed queued send and keeps the remaining text", async () => {
    const { app, notices, attempts, error } = unconfirmedSend();
    await app.newChat.start("/hub/wt/main", "Fix it", { kind: "new" }, { run: null }, { queued: ["Check tests", "Then the docs"] });
    app.newChat.setDraft("s1", "Still typing");

    await app.newChat.onFrame("chat-start", { start: "s1", step: "done", state: "completed", session: "chat-9" });
    expect(attempts).toEqual(["Check tests"]);
    expect(app.composing.draft("chat-9")).toBe("Then the docs\n\nStill typing");
    expect(notices).toEqual([error]);
  });

  it("shows an unconfirmed direct send without offering a retry or clearing the draft", async () => {
    const { app, notices, attempts, error } = unconfirmedSend();
    app.composing.setDraft("chat-9", "Check tests");

    expect(await app.composing.send("chat-9", "Check tests")).toBe("unconfirmed");
    expect(attempts).toEqual(["Check tests"]);
    expect(notices).toEqual([error]);
    expect(app.composing.input("chat-9")).toMatchObject({ busy: "idle", banner: null });
    expect(app.composing.draft("chat-9")).toBe("Check tests");
  });
});

describe("new chat starting drafts and queue", () => {
  it("keeps a failed queued message ahead of the unfinished draft in the chat's text box", async () => {
    const sent: string[] = [];
    const { app, notices } = makeApp((text) => {
      if (text === "Second queued") return new Response("chair is gone", { status: 500 });
      sent.push(text);
      return jsonResponse({ ok: true });
    });

    await app.newChat.start("/hub/wt/main", "Fix it", { kind: "new" }, { run: null });
    app.newChat.setDraft("s1", "First queued");
    app.newChat.queue("s1");
    app.newChat.setDraft("s1", "Second queued");
    app.newChat.queue("s1");
    app.newChat.setDraft("s1", "Still typing");

    await app.newChat.onFrame("chat-start", { start: "s1", step: "done", state: "completed", session: "chat-9" });
    expect(sent).toEqual(["First queued"]);
    expect(app.composing.draft("chat-9")).toBe("Second queued\n\nStill typing");
    expect(notices).toEqual(["Your next message did not send: chair is gone. It is in the chat's text box."]);
  });

  it("keeps the queue ahead of the draft when the listing fails with an older working chair in memory", async () => {
    const sent: string[] = [];
    const { app } = makeApp((text) => {
      sent.push(text);
      return jsonResponse({ ok: true });
    });
    app.draft.tree = null;
    await app.newChat.start("/hub/wt/main", "", { kind: "here" }, { run: null });
    app.newChat.setDraft("s1", "Queued");
    app.newChat.queue("s1");
    app.newChat.setDraft("s1", "Still typing");

    await app.newChat.onFrame("chat-start", { start: "s1", step: "done", state: "completed", session: "chat-9" });
    expect(sent).toEqual([]);
    expect(app.composing.draft("chat-9")).toBe("Queued\n\nStill typing");
  });

  it.each(["blocked", "missing"])("keeps queued text when the chair is %s between messages", async (state) => {
    const sent: string[] = [];
    const { app } = makeApp((text) => {
      sent.push(text);
      app.draft.snapshot = { version: 2, sessions: [session({ id: "chat-9" })], agents: { "chat-9": state === "blocked" ? [chair({ state })] : [] } };
      return jsonResponse({ ok: true });
    });
    await app.newChat.start("/hub/wt/main", "", { kind: "here" }, { run: null });
    for (const text of ["First", "Second"]) {
      app.newChat.setDraft("s1", text);
      app.newChat.queue("s1");
    }

    await app.newChat.onFrame("chat-start", { start: "s1", step: "done", state: "completed", session: "chat-9" });
    expect(sent).toEqual(["First"]);
    expect(app.composing.draft("chat-9")).toBe("Second");
  });

  it("pulls queued messages back into an empty draft for editing", async () => {
    const { app } = makeApp(() => jsonResponse({ ok: true }));
    await app.newChat.start("/hub/wt/main", "", { kind: "here" }, { run: null });
    app.newChat.setDraft("s1", "First");
    app.newChat.queue("s1");
    app.newChat.setDraft("s1", "Second");
    app.newChat.queue("s1");

    app.newChat.pullQueued("s1");
    expect(app.newChat.state.starts.s1).toMatchObject({ queued: [], draft: "First\n\nSecond" });
  });
});
