import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { Api } from "../core/api";
import { App } from "../core/app";
import type { TreeView } from "../core/nav";
import { folderFacts } from "../core/nav-fixtures";
import type { Target } from "../core/new-chat-places";
import { ComposerOverlay, ComposerPage } from "./composer-new";
import { PreviewCard } from "./composer-new-preview";

function makeTree(sendKey?: "return" | "commandReturn", single = false): TreeView {
  const projects = single
    ? [{ path: "/swarm", title: "swarm", folder: false }]
    : [
        { path: "/alpha", title: "alpha", folder: false },
        { path: "/swarm", title: "swarm", folder: false },
        { path: "/thine", title: "thine", folder: true },
        { path: "/zed", title: "zed", folder: false },
      ];
  return {
    version: 1,
    revision: "r1",
    view: "workspaces",
    sections: [],
    chats: [],
    projects,
    workspaces: {
      "/alpha/wt/main": folderFacts("/alpha", "main", { startsChatWorktree: true }),
      "/swarm/wt/main": folderFacts("/swarm", "main", { startsChatWorktree: true }),
      "/thine": folderFacts("/thine", "thine"),
      "/zed/wt/main": folderFacts("/zed", "main", { startsChatWorktree: true }),
    },
    selectedRow: null,
    archivedStatus: null,
    choicesError: null,
    prefs: sendKey ? { sendKey } : {},
  };
}

function makeApp(options: { sendKey?: "return" | "commandReturn"; workspace?: string; single?: boolean; openOverlay?: boolean } = {}): App {
  const app = new App(new Api("test"));
  app.draft.tree = makeTree(options.sendKey, options.single);
  app.draft.workspace = options.workspace ?? "/swarm/wt/main";
  app.notify();
  if (options.openOverlay) {
    app.newChat.open(options.workspace ?? "/swarm/wt/main");
  }
  return app;
}

describe("new chat composer", () => {
  it("shows Return to start and Shift+Return for new line when Return mode is active", () => {
    const html = renderToStaticMarkup(createElement(ComposerPage, { app: makeApp({ sendKey: "return" }) }));
    expect(html).toContain(">↵</kbd> start");
    expect(html).toContain(">⇧↵</kbd> new line");
    expect(html).not.toContain(">↵</kbd> new line");
  });

  it("shows Cmd+Return to start and Return for new line in default commandReturn mode", () => {
    const html = renderToStaticMarkup(createElement(ComposerPage, { app: makeApp({ sendKey: "commandReturn" }) }));
    expect(html).toContain(">⌘↵</kbd> start");
    expect(html).toContain(">↵</kbd> new line");
  });

  it("renders a visual project list with up/down click distances when multiple projects exist", () => {
    const html = renderToStaticMarkup(createElement(ComposerPage, { app: makeApp({ workspace: "/swarm/wt/main" }) }));
    expect(html).toContain('data-testid="new-chat-projects"');
    expect(html).toContain('aria-current="true"');
    expect(html).toContain("↑1");
    expect(html).toContain("↓1");
    expect(html).toContain("↓2");
    expect(html).toContain("2/4");
  });

  it("omits the project list when only one project is available", () => {
    const html = renderToStaticMarkup(createElement(ComposerPage, { app: makeApp({ single: true }) }));
    expect(html).not.toContain('data-testid="new-chat-projects"');
  });

  it("keeps constant composer width and textarea rows in both overlay and page", () => {
    const pageHtml = renderToStaticMarkup(createElement(ComposerPage, { app: makeApp({ workspace: "/swarm/wt/main" }) }));
    const overlayHtml = renderToStaticMarkup(createElement(ComposerOverlay, { app: makeApp({ workspace: "/thine", openOverlay: true }) }));
    expect(overlayHtml).toContain('data-testid="composer-overlay"');
    expect(overlayHtml).toContain("flex items-start justify-center");
    expect(overlayHtml).toContain("w-[min(680px,calc(100%-32px))]");
    expect(pageHtml).toContain("w-[min(680px,calc(100%-32px))]");
    expect(pageHtml).toContain('rows="4"');
    expect(overlayHtml).toContain('rows="4"');
  });

  it("keeps PreviewCard at a constant minimum height across plain folders and git repos with setup", () => {
    const plain: Target = { cwd: "/thine", project: "/thine", title: "thine", git: false };
    const git: Target = { cwd: "/swarm/wt/main", project: "/swarm", title: "swarm", git: true };
    const plainHtml = renderToStaticMarkup(createElement(PreviewCard, { target: plain, place: { kind: "here" }, worktree: false, preview: null }));
    const gitHtml = renderToStaticMarkup(
      createElement(PreviewCard, {
        target: git,
        place: { kind: "new" },
        worktree: true,
        preview: { base: "origin/main", fetchedUnixS: 1700000000, setup: "scripts/setup.sh" },
      }),
    );
    expect(plainHtml).toContain("min-h-[172px]");
    expect(gitHtml).toContain("min-h-[172px]");
    expect(gitHtml).toContain("grid-cols-[72px_minmax(0,1fr)]");
  });
});
