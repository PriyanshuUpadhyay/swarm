import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { Api } from "../core/api";
import { App } from "../core/app";
import type { Starting } from "../core/new-chat";
import { StartingView } from "./starting-view";

function makeApp(): App {
  return new App(new Api("test"));
}

function makeStart(overrides: Partial<Starting> = {}): Starting {
  return {
    id: "s1",
    cwd: "/repo",
    place: { kind: "new" },
    from: "/repo",
    title: "New chat",
    prompt: "",
    run: { role: "chat", run: { provider: "codex", model: "gpt-5", effort: "high", account: null } },
    steps: [
      { step: "worktree", words: "Make the worktree", state: "completed", error: null },
      { step: "setup", words: "Run the setup script", state: "running", error: null },
    ],
    workspace: "/repo/wt/new",
    branch: "swarm/new-chat",
    setup: { workspace: "/repo/wt/new", state: "running", output: "pnpm install\n", exitCode: null, error: null },
    error: null,
    queued: [],
    draft: "Check the logs",
    ...overrides,
  };
}

function render(start: Starting) {
  return renderToStaticMarkup(createElement(StartingView, { app: makeApp(), start }));
}

describe("StartingView", () => {
  it("renders the chat shell with setup progress in the middle and the composer at the bottom", () => {
    const html = render(makeStart());
    expect(html).toContain('data-testid="starting-chat"');
    expect(html).toContain('class="strip"');
    expect(html).toContain('class="strip-chat"');
    expect(html).toContain('class="chat-input');
    expect(html).toContain('data-testid="composer"');
    expect(html).toContain('data-testid="start-steps"');
    expect(html).toContain("Make the worktree");
    expect(html).toContain("swarm/new-chat");
    expect(html).toContain("Run the setup script");
    expect(html).toContain('data-testid="setup-output"');
    expect(html).toContain("pnpm install");
    expect(html).toContain("Check the logs");
    expect(html).toContain('data-testid="send"');
    expect(html.indexOf('data-testid="start-steps"')).toBeLessThan(html.indexOf('data-testid="composer"'));
  });

  it("shows the first prompt and queued messages as chat bubbles", () => {
    const html = render(makeStart({ prompt: "Fix the parser", queued: ["Also run tests"], draft: "" }));
    expect(html).toContain("Fix the parser");
    expect(html).toContain("Also run tests");
    expect(html).toContain('class="bubble queued"');
    expect(html).toContain("</kbd> to edit queued messages");
  });

  it("shows failure controls without an active composer when the start fails", () => {
    const html = render(makeStart({ error: "setup failed" }));
    expect(html).toContain('data-state="failed"');
    expect(html).toContain('data-testid="start-error"');
    expect(html).toContain('data-testid="start-retry"');
    expect(html).not.toContain('data-testid="composer"');
  });
});
