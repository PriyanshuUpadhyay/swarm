// The run chip: its label, the outcome of a pick, and the saved carry mode.

import { describe, expect, it } from "vitest";
import { Api } from "./api";
import { App } from "./app";
import { chair, session } from "./chat-fixtures";
import { accountCli, accountColor, agentInput, chooseModel, cliName, levelWord, limitText, runLabel, runTip, savedCarry, switchOutcome, usageLabel, usageTitle } from "./composer";
import { harness } from "./composer-harness";
import { tree } from "./nav-fixtures";
import type { Meter } from "./settings-types";


describe("run chip", () => {
  const run = (provider: string, model: string | null, effort: string | null = null, account: string | null = null) => ({ provider, model, effort, account });

  it.each([
    { state: "working", usage_limit: {}, switchCarry: "summary", carry: "file" },
    { state: "working", usage_limit: {}, switchCarry: "clean", carry: "clean" },
    { state: "error", usage_limit: null, switchCarry: "summary", carry: "file" },
    { state: "done", usage_limit: null, switchCarry: "summary", carry: "summary" },
  ] as const)("switches from $state with $switchCarry selected using $carry", ({ state, usage_limit, switchCarry, carry }) => {
    const { app, posts, snapshot } = harness(undefined, () => new Promise(() => {}));
    app.draft.tree = { ...tree([]), prefs: { switchCarry } };
    snapshot({ state, usage_limit });
    app.life.pickRun("chat", { provider: "codex", model: "gpt-5", effort: null, account: null });
    expect(posts).toEqual([{ path: "/api/chat/continue", body: { old_session: "chat", provider: "codex", model: "gpt-5", carry } }]);
  });

  it("defers a pick during a reply and accepts confirmation when the reply hits a usage limit", () => {
    const { app, posts, snapshot } = harness(undefined, () => new Promise(() => {}));
    app.draft.openId = "chat";
    snapshot({ state: "working" });
    app.life.pickRun("chat", { provider: "claude", model: "sonnet", effort: null, account: null });
    expect(app.life.runBusy("chat")).toBe(true);
    snapshot({ state: "working", usage_limit: {} });
    expect(posts).toEqual([]);
    expect(app.life.runBusy("chat")).toBe(false);
    app.life.confirmSwitch("chat");
    expect(posts).toEqual([{ path: "/api/chat/continue", body: { old_session: "chat", provider: "claude", model: "sonnet", carry: "resume" } }]);
  });

  it("names the account, model and thinking, and the CLI where no account is", () => {
    expect(runLabel(agentInput(session(), [chair({ provider: "claude", model: "claude-sonnet-5-5", effort: "high", account: "work" })]))).toBe("work · claude-sonnet-5-5 · high");
    expect(runLabel(agentInput(session({ chair_provider: "pi" }), [chair({ provider: "pi" })]))).toBe("Pi · Default model");
  });

  it("shows the current run in the tooltip and uses distinct dots for two accounts", () => {
    const current = run("claude", "sonnet-test", "high", "work");
    expect(runTip(current)).toMatch(/Claude[^\n]*work\s+sonnet-test[^\n]*High/);

    const dots = ["work", "home"].map(accountColor);
    expect(dots).toEqual(Array(2).fill(expect.stringMatching(/^oklch\([^)]+\)$/)));
    expect(new Set(dots).size).toBe(2);
  });

  it("resumes inside one CLI, also on another Codex account, and hands off to another CLI", () => {
    expect(switchOutcome(run("claude", "a"), run("claude", "a"))).toBe("none");
    expect(switchOutcome(run("claude", "a"), run("claude", "b", "high", "work"))).toBe("resume");
    // One pi session runs Claude and GPT models.
    expect(switchOutcome(run("pi", "anthropic/x"), run("pi", "openai-codex/y"))).toBe("resume");
    expect(switchOutcome(run("codex", "a", null, "one"), run("codex", "a", null, "two"))).toBe("resume");
    // A Codex chat with no account picked stays in its own.
    expect(switchOutcome(run("codex", "a", null, "one"), run("codex", "a"))).toBe("none");
    expect(switchOutcome(run("claude", "a"), run("agy", "a"))).toBe("handoff");
  });

  it("names each thinking level in plain words and keeps an unknown id as written", () => {
    expect(["low", "medium", "high", "xhigh", "max", "ultra", "minimal", "turbo"].map(levelWord)).toEqual(["Low", "Medium", "High", "Extra high", "Max", "Ultra", "Minimal", "turbo"]);
  });

  it("shows what is left in each limit window of one account, and the summary when no meter is read", () => {
    const meter = (account: string | null, window: string, minutes: number | null, used: number | null): Meter => ({ provider: "claude", account, label: "x", window, window_minutes: minutes, used_pct: used, reset_time_seconds: null, state: "fresh", reason: null, reason_code: null, as_of_seconds: null });
    const meters = [meter("work", "5h", 300, 38), meter("work", "7d", 10080, 60), meter("home", "5h", 300, 5), { ...meter("work", "primary", 300, 1), provider: "codex" }];
    expect(limitText(meters, "claude", "work", null)).toEqual({ text: "5h 62% · wk 40%", left: 40 });
    expect(limitText(meters, "codex", "work", null)).toEqual({ text: "5h 99%", left: 99 });
    expect(limitText(meters, "claude", "other", "38% left")).toEqual({ text: "38% left", left: null });
    // A meter with no percent read shows the summary too.
    expect(limitText([meter("work", "fb", null, null)], "claude", "work", "38% left")).toEqual({ text: "38% left", left: null });
    expect(limitText([meter("work", "fb", null, null)], "claude", "work", null)).toEqual({ text: "", left: null });
    // Claude's Fable week (src/usage/claude.rs "fb") is a week too, but not the plain weekly limit.
    expect(limitText([meter("work", "5h", 300, 38), meter("work", "7d", 10080, 60), meter("work", "fb", 10080, 90)], "claude", "work", null).text).toBe("5h 62% · wk 40% · Fable wk 10%");
    // A named Codex limit keeps its id, so two limits do not read the same.
    const spark = { ...meter("work", "codex_spark:primary", 300, 10), provider: "codex" };
    expect(limitText([spark, { ...meter("work", "primary", 300, 40), provider: "codex" }], "codex", "work", null).text).toBe("codex_spark 5h 90% · 5h 60%");
  });

  it("names the meter Context and says what its number means", () => {
    expect(usageLabel({ context: { context_tokens: 41_200 }, remaining_percent: 79 })).toBe("Context 79% left");
    expect(usageTitle({ context: { context_tokens: 41_200 }, remaining_percent: 79 })).toBe("Context of this chat: 79% of the window is left.");
    expect(usageTitle({ context: { context_tokens: 41_200 } })).toBe("Context of this chat: 41K tokens.");
    expect(usageTitle(null)).toBe("The context of this chat is not known yet.");
  });

  it("names each CLI the same way in the chip, the list and the outcome", () => {
    expect([cliName("agy"), cliName("pi"), cliName("claude"), cliName("codex")]).toEqual(["AGY", "Pi", "Claude", "Codex"]);
    expect(runLabel(agentInput(session({ chair_provider: "agy" }), [chair({ provider: "agy" })]))).toBe("AGY · Default model");
  });

  it("uses File when no carry mode is saved and keeps explicit choices", () => {
    expect(savedCarry(undefined)).toBe("file");
    expect(savedCarry({ switchCarry: "summary" })).toBe("summary");
    expect(savedCarry({ switchCarry: "clean" })).toBe("clean");
  });

  it("names an unknown CLI by its id, also one that is an Object key", () => {
    expect(cliName("constructor")).toBe("constructor");
    expect(cliName("gemini")).toBe("gemini");
  });

  it("picks a model with a level it takes and keeps the account picked for its CLI", () => {
    const claude = { id: "claude", efforts: ["low", "medium", "high"], default_effort: "medium" };
    const codex = { id: "codex", efforts: ["low", "medium", "high"], default_effort: "medium" };
    const current = run("claude", "a", "high", "work");
    // A model that takes only low and ultra gets one of those, not the CLI's default.
    expect(chooseModel(current, current, codex, { id: "sol", efforts: ["low", "ultra"] }).effort).toBe("low");
    // An account picked in the popover stays when another model of the same CLI is picked.
    const picked = { ...current, account: "personal" };
    expect(chooseModel(current, picked, claude, "b").account).toBe("personal");
    // Back from another CLI, the chat's own account comes back.
    expect(chooseModel(current, run("codex", "x"), claude, "b").account).toBe("work");
    expect(chooseModel(current, current, codex, "x").account).toBeNull();
    // A Claude account never follows a Pi model that runs on a Codex login.
    const pi = { id: "pi", efforts: ["low"], default_effort: "low" };
    const bridge = run("pi", "claude-bridge/claude-opus-5-5", "low", "work");
    expect(chooseModel(bridge, bridge, pi, "openai-codex/gpt-6-sol").account).toBeNull();
    expect(chooseModel(bridge, bridge, pi, "claude-bridge/claude-sonnet-5-5").account).toBe("work");
    expect(chooseModel(current, current, { id: "agy", efforts: [], default_effort: "" }, { id: "claude-sonnet-4-6", efforts: [] }).effort).toBeNull();
    // A model's own default comes before the CLI's.
    expect(chooseModel(current, run("codex", "x", "minimal"), codex, { id: "deep", efforts: ["low", "high"], default_effort: "high" }).effort).toBe("high");
    // A level the model lists but the CLI's launch does not take is never picked.
    expect(chooseModel(current, run("codex", "x", "minimal"), codex, { id: "mini", efforts: ["minimal", "high"] }).effort).toBe("high");
  });
});

it.each([
  { carry: "resume", provider: "claude", model: "sonnet" },
  { carry: "clean", provider: "codex", model: "gpt-5" },
] as const)("ignores a delayed file failure during a new $carry switch", async ({ carry, provider, model }) => {
  const first = { error: "File transfer failed", carry: "file" };
  const next = { error: "Switch refused" };
  const replies = [first, next];
  const { life } = new App(new Api("test", () => Promise.resolve(Response.json(replies.shift(), { status: 409 }))));
  await life.switchModel("chat", "codex", "gpt-5", null, null, "summary");

  const switching = life.switchModel("chat", provider, model, null, null, carry);
  life.onHandoff({ old_session: "chat", phase: "failed", ...first });
  expect.soft(life.state.handoffs.chat).toMatchObject({ phase: "preparing", carry, error: null });
  await switching;
  expect(life.state.handoffs.chat).toMatchObject({ phase: "failed", carry, error: next.error });
});

describe("accountCli", () => {
  it("gives a Pi claude-bridge model Claude's accounts and leaves other runs on their own CLI", () => {
    expect(accountCli("pi", "claude-bridge/claude-opus-5-5")).toBe("claude");
    expect(accountCli("pi", "openai-codex/gpt-6-sol")).toBe("codex");
    expect(accountCli("pi", "anthropic/claude-haiku-5-5")).toBe("pi");
    expect(accountCli("pi", null)).toBe("pi");
    expect(accountCli("codex", "gpt-6-sol")).toBe("codex");
  });
});
