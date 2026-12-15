import { describe, expect, it } from "vitest";
import { Api } from "./api";
import { App } from "./app";

describe("model switch progress", () => {
  it.each([
    ["stream", "file"], ["HTTP", "file"], ["unconfirmed HTTP", "file"], ["neither", "summary"],
  ])("shows the actual transfer on failure when %s reports a file", async (source, carry) => {
    const sendUnconfirmed = source === "unconfirmed HTTP" ? true : undefined;
    const error = sendUnconfirmed ? "Send unconfirmed" : "Start failed";
    const body = { error, carry: source.endsWith("HTTP") ? "file" : undefined, sendUnconfirmed };
    const status = sendUnconfirmed ? 409 : 500;
    const { life } = new App(new Api("test", () => Promise.resolve(Response.json(body, { status }))));
    const switching = life.switchModel("old", "codex", "gpt-5", null, null, "summary");
    const { attempt } = life.state.handoffs.old;
    if (source === "stream") {
      life.onHandoff({ old_session: "old", attempt, phase: "preparing", carry: "file" });
      expect(life.state.handoffs.old).toMatchObject({ carry: "file" });
    }

    await switching;
    expect(life.state.handoffs.old).toMatchObject({ phase: "failed", carry, error });
    life.onHandoff({ old_session: "old", attempt, phase: "starting" });
    expect(life.state.handoffs.old).toMatchObject({ phase: "failed" });
  });

  it.each([
    { carry: "summary", provider: "codex", model: "gpt-5" },
    { carry: "file", provider: "codex", model: "gpt-5" },
    { carry: "resume", provider: "claude", model: "sonnet" },
    { carry: "clean", provider: "codex", model: "gpt-5" },
  ] as const)("ignores a delayed file failure during a new $carry switch", async ({ carry, provider, model }) => {
    const first = { error: "File transfer failed", carry: "file" };
    const next = { error: "Switch refused" };
    const replies = [first, next];
    const { life } = new App(new Api("test", () => Promise.resolve(Response.json(replies.shift(), { status: 409 }))));
    await life.switchModel("chat", "codex", "gpt-5", null, null, "summary");

    const { attempt } = life.state.handoffs.chat;
    const switching = life.switchModel("chat", provider, model, null, null, carry);
    life.onHandoff({ old_session: "chat", attempt, phase: "failed", ...first });
    expect.soft(life.state.handoffs.chat).toMatchObject({ phase: "preparing", carry, error: null });
    await switching;
    expect(life.state.handoffs.chat).toMatchObject({ phase: "failed", carry, error: next.error });
  });
});

it("ignores a late HTTP failure after the stream settled the earlier switch", async () => {
  let finish!: (response: Response) => void;
  const response = new Promise<Response>((resolve) => { finish = resolve; });
  const requests = [response];
  const { life } = new App(new Api("test", () => requests.shift() ?? new Promise<Response>(() => {})));
  const first = life.switchModel("chat", "codex", "gpt-5", null);
  const { attempt } = life.state.handoffs.chat;
  life.onHandoff({ old_session: "chat", attempt, phase: "failed", error: "Start failed" });
  void life.switchModel("chat", "claude", "sonnet", null, null, "summary");
  expect(life.state.handoffs.chat.phase).toBe("preparing");

  finish(Response.json({ error: "Start failed" }, { status: 409 }));
  await first;
  expect(life.state.handoffs.chat).toMatchObject({ phase: "preparing", carry: "summary" });
});
