import { expect, test } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { open, saveSidebarState, shootThemes } from "./lifecycle-helpers";

test("Changes reads detail and checks for the newest open pull request", async ({ page }) => {
  const restore = saveSidebarState();
  const home = process.env.SWARM_E2E_HOME!;
  const dir = process.env.SWARM_E2E_GIT_DIR!;
  const session = process.env.SWARM_E2E_GIT!;
  const list = join(home, "pr-list");
  const view = join(home, "pr-view");
  const before = [list, view].map((path) => [path, existsSync(path) ? readFileSync(path) : null] as const);
  const rev = (name: string) => execFileSync("git", ["-C", dir, "rev-parse", name], { encoding: "utf8" }).trim();
  const pr = (number: number, title: string, updatedAt: string) => ({
    number, title, updatedAt, body: "", state: "OPEN", isDraft: false, baseRefName: "main", baseRefOid: rev("origin/main"),
    headRefName: "feature", headRefOid: rev("HEAD"), headRepository: { nameWithOwner: "example/project" },
    url: `https://github.com/example/project/pull/${number}`, statusCheckRollup: [],
  });
  const newest = pr(221, "Newest branch change", "2026-11-27T12:00:00Z");
  try {
    writeFileSync(list, JSON.stringify([pr(195, "Older branch change", "2026-11-24T12:00:00Z"), newest]));
    writeFileSync(view, JSON.stringify({ ...newest, statusCheckRollup: [
      { __typename: "CheckRun", name: "newest-check", status: "COMPLETED", conclusion: "SUCCESS" },
    ] }));
    await open(page);
    await page.getByTestId("tree-row").and(page.locator(`[data-session="${session}"]`)).locator(".chat-title").click();
    const fetched = page.waitForResponse((res) => new URL(res.url()).pathname === "/api/pr");
    await page.getByTestId("show-pr").click();
    const response = await fetched;
    expect(response.status(), await response.text()).toBe(200);
    const panel = page.getByTestId("pr-panel");
    await expect(panel.getByTestId("pr-title")).toHaveText("Newest branch change #221");
    await expect(panel.getByRole("link", { name: "#221" })).toHaveAttribute("href", newest.url);
    await expect(panel.getByTestId("checks-summary")).toHaveText("1 passed");
    await expect(panel.getByTestId("check")).toContainText("newest-check");
  } finally {
    for (const [path, contents] of before) {
      if (contents) writeFileSync(path, contents); else rmSync(path, { force: true });
    }
    restore();
  }
});

const choices = Array.from({ length: 10 }, (_, i) => ({
  number: 221 - i,
  url: `https://github.com/example/project/pull/${221 - i}`,
  state: i % 2 ? "draft" : "open",
  ci: i % 2 ? "pending" : "passed",
  title: i === 0 ? "Build the sidebar" : `PR for change ${i}`,
  updatedAt: new Date(Date.now() - i * 3600_000).toISOString(),
}));

test("both PR chips open the same complete link list without selecting a chat", async ({ page }) => {
  const restore = saveSidebarState();
  const session = process.env.SWARM_E2E_GIT!;
  try {
    await page.route("**/api/tree?*", async (route) => {
      const res = await route.fetch();
      const tree = await res.json();
      const workspace = tree.chats.find((row: { selection?: { chat: string; workspace: string } }) => row.selection?.chat === session)?.selection?.workspace;
      if (workspace) Object.assign(tree.workspaces[workspace], { pr: choices[0], prChoices: choices });
      await route.fulfill({ response: res, json: tree });
    });
    await open(page);
    const row = page.getByTestId("tree-row").and(page.locator(`[data-session="${session}"]`));
    const height = (await row.boundingBox())!.height;
    const list = page.getByTestId("pr-list").filter({ visible: true });
    const count = (target: typeof row) => target.getByRole("button", { name: "Show 10 open pull requests" });
    await expect(count(row)).toHaveText("+9");
    const current = await row.getAttribute("aria-current");
    await count(row).click();
    await expect(list).toBeVisible();
    expect(await row.getAttribute("aria-current")).toBe(current);
    await expect(list.getByRole("link")).toHaveCount(10);
    for (const [i, choice] of choices.entries()) {
      await expect(list.getByRole("link").nth(i)).toHaveAttribute("href", choice.url);
    }
    await expect(list.getByRole("link").first()).toContainText("Build the sidebar");
    await expect(list.getByRole("link").first()).toContainText("CI passed");
    await expect(list).toHaveCSS("width", "460px");
    expect(await list.locator("ul").evaluate((el) => el.scrollHeight > el.clientHeight)).toBe(true);
    expect((await row.boundingBox())!.height).toBe(height);
    await page.keyboard.press("Escape");
    await expect(list).toHaveCount(0);
    await expect(count(row)).toBeFocused();

    await page.mouse.move(0, 0);
    await row.getByTestId("pr-chip").hover();
    await expect(list).toBeVisible();
    await page.mouse.move(0, 0);
    await expect(list).toHaveCount(0);
    await row.focus();
    await row.press("Alt+ArrowDown");
    await expect(list.getByRole("link").first()).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(row).toBeFocused();
    await row.locator(".chat-title").click();
    const bar = page.getByTestId("branch-bar");
    const chip = bar.getByTestId("pr-chip");
    await expect(count(bar)).toHaveText("+9");
    await chip.hover();
    await expect(list).toBeVisible();
    const shots = resolve(import.meta.dirname, "../../tmp/shots/5");
    await shootThemes(page, `${shots}/pr-branch-list`);
    await page.mouse.move(0, 0);
    await expect(list).toHaveCount(0);
    await count(bar).click();
    await expect(list).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(count(bar)).toBeFocused();
    await chip.focus();
    await chip.press("ArrowDown");
    await expect(list.getByRole("link").first()).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(chip).toBeFocused();
    await count(row).click();
    await shootThemes(page, `${shots}/pr-sidebar-list`);
    if (process.env.E2E_SHOTS) {
      await page.keyboard.press("Escape");
      await page.setViewportSize({ width: 430, height: 700 });
      await count(bar).click();
      await expect(list).toHaveCSS("width", "414px");
      await shootThemes(page, `${shots}/pr-branch-list-narrow`);
    }
  } finally {
    await page.unrouteAll({ behavior: "ignoreErrors" });
    restore();
  }
});
