import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { assert, describe, expect, it } from "vitest";
import { Api } from "../core/api";
import { App } from "../core/app";
import { navRows, type NavRow, type Section, type SidebarRow } from "../core/nav";
import { chat, folderFacts, row, tree } from "../core/nav-fixtures";
import { rowActions, SEP } from "./row-actions";
import { RowView } from "./sidebar-row";

const section: Section = {
  id: "project:/repo",
  kind: "project",
  path: "/repo",
  folder: false,
  collapseId: "project:/repo",
  expanded: true,
  title: "repo",
  status: "blocked",
  fields: [],
  rows: [],
};

function chatRow(overrides: Partial<SidebarRow> = {}): NavRow {
  const row: SidebarRow = {
    id: "chat:ask",
    kind: "chat",
    depth: 0,
    parentId: null,
    expanded: false,
    hasChildren: false,
    childrenSummary: null,
    title: "Fix login",
    detail: "",
    status: "blocked",
    counts: [],
    age: "1m",
    help: "Fix login\n/repo",
    pinned: false,
    archived: false,
    missing: false,
    newChatEnabled: false,
    startsChatWorktree: false,
    dimmed: false,
    fields: [{ field: "status", text: "blocked", status: "blocked" }],
    selection: { workspace: "/repo", chat: "ask", agentSession: null, agent: null },
    ...overrides,
  };
  return { id: row.id, kind: "chat", level: 2, expanded: null, parentId: section.id, section, row };
}

function render(row: NavRow) {
  return renderToStaticMarkup(
    createElement(RowView, {
      row,
      selected: false,
      marked: null,
      current: false,
      open: false,
      archive: false,
      canNewIn: false,
      facts: undefined,
    }),
  );
}

describe("sidebar chat rows", () => {
  it("offers workspace actions only on grouped chats outside their parent worktree", () => {
    const app = new App(new Api("test"));
    const primary = row("/repo/wt/feature", "workspace", 0, { hasChildren: true });
    const dev = chat("dev", primary.id);
    const review = chat("review", "/repo/wt/pr-42", { parentId: primary.id, standsForWorkspace: false });
    app.draft.tree = tree([{ ...section, rows: [primary, dev, review] }]);
    app.draft.tree.workspaces["/repo/wt/pr-42"] = folderFacts("/repo", "Review 42");
    app.notify();

    const rename = (id: string) => {
      const target = navRows(app.state.tree).find((r) => r.id === id);
      assert.isDefined(target);
      return rowActions(app, target).filter((a) => a !== SEP).find((a) => a.label === "Rename workspace…");
    };
    expect(rename(dev.id)).toBeUndefined();
    rename(review.id)?.run();
    expect(app.life.dialog("rename")?.value).toBe("Review 42");
  });

  it("shows Needs you in amber with the question and waiting mark in place", () => {
    const html = render(chatRow({ needsYou: true, detail: "Approve this change?" }));
    expect(html).toMatch(/class="[^"]*\bglyph waiting"[^>]*aria-label="Needs you"[^>]*data-tip="Needs you"/);
    expect(html).toContain('class="text-waiting font-medium">Needs you</span>');
    expect(html).toContain(" · Approve this change?");
    expect(html).not.toContain(">waiting<");
  });

  it("keeps plain waiting for a blocked chat without a live prompt", () => {
    const html = render(chatRow({ detail: "Waiting for build" }));
    expect(html).toMatch(/class="[^"]*\bglyph waiting"[^>]*aria-label="waiting"/);
    expect(html).toContain(">waiting<");
    expect(html).not.toContain("Needs you");
    expect(html).not.toContain("Waiting for build");
  });

  it("keeps the amber dot and waiting word for a usage-limited chat", () => {
    const html = render(
      chatRow({
        status: "done",
        fields: [{ field: "status", text: "Waiting", status: "blocked" }],
      }),
    );
    expect(html).toContain('class="needs-dot"');
    expect(html).toContain(">waiting<");
    expect(html).not.toContain("Needs you");
  });
});
