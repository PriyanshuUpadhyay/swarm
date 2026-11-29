import { expect, test } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { open, saveSidebarState, shootThemes } from "./lifecycle-helpers";
import type { PrChoice, TreeView } from "../src/core/nav";
import { mockStream, streamFrame } from "./ux-helpers";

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

const choices: PrChoice[] = Array.from({ length: 10 }, (_, i) => ({
  number: 221 - i,
  url: `https://github.com/example/project/pull/${221 - i}`,
  state: i % 2 ? "draft" : "open",
  ci: i % 2 ? "pending" : "passed",
  title: i === 0 ? "Build the sidebar" : `PR for change ${i}`,
  updatedAt: new Date(Date.now() - i * 3600_000).toISOString(),
}));

async function stubPrFacts(page: import("@playwright/test").Page, count: () => number) {
  const session = process.env.SWARM_E2E_GIT!;
  await page.route("**/api/tree?*", async (route) => {
    const res = await route.fetch();
    const tree: TreeView = await res.json();
    const workspace = tree.chats.find((row) => row.selection?.chat === session)?.selection?.workspace;
    if (workspace) Object.assign(tree.workspaces[workspace], { pr: choices[0], prChoices: count() > 1 ? choices.slice(0, count()) : null });
    await route.fulfill({ response: res, json: tree });
  });
}

test("PR hover does not dismiss an open run picker", async ({ page }) => {
  const restore = saveSidebarState();
  try {
    await stubPrFacts(page, () => choices.length);
    await open(page);
    await page.getByTestId("tree-row").and(page.locator(`[data-session="${process.env.SWARM_E2E_GIT}"]`)).locator(".chat-title").click();
    const chip = page.getByTestId("branch-bar").getByTestId("pr-chip");
    await chip.scrollIntoViewIfNeeded();
    await page.getByTestId("model-chip").click();
    const picker = page.getByTestId("run-popover");
    await expect(picker).toBeVisible();
    await chip.hover();
    // Observe past the 300 ms preview delay before asserting that it did not open.
    await page.waitForTimeout(360);
    await expect(picker).toBeVisible();
    await expect(page.getByTestId("pr-list").filter({ visible: true })).toHaveCount(0);
  } finally {
    await page.unrouteAll({ behavior: "ignoreErrors" });
    restore();
  }
});

test("the branch PR link retains focus when a second PR arrives", async ({ page }) => {
  const restore = saveSidebarState();
  let size = 1;
  const refresh = async (count: number) => {
    size = count;
    await streamFrame(page, "snapshot", { version: -1 });
  };

  try {
    await mockStream(page, "multi-pr");
    await stubPrFacts(page, () => size);
    await open(page);
    await page.getByTestId("tree-row").and(page.locator(`[data-session="${process.env.SWARM_E2E_GIT}"]`)).locator(".chat-title").click();
    const bar = page.getByTestId("branch-bar");
    const chip = bar.getByTestId("pr-chip");
    await chip.scrollIntoViewIfNeeded();
    await chip.focus();
    await expect(chip).toBeFocused();

    await refresh(2);
    const button = bar.getByRole("button", { name: "Show 2 open pull requests" });
    await expect(button).toBeVisible();
    await expect(chip).toBeFocused();
    await button.click();
    await expect(button).toHaveAttribute("aria-expanded", "true");

    await refresh(1);
    await expect(button).toHaveCount(0);

    await refresh(2);
    await expect(button).toHaveAttribute("aria-expanded", "false");
    await expect(bar.getByTestId("pr-list")).toBeHidden();
  } finally {
    await page.unrouteAll({ behavior: "ignoreErrors" });
    restore();
  }
});

test("the PR list fits all of its first eight rows on the side with room", async ({ page }) => {
  const restore = saveSidebarState();
  let count = 4;
  try {
    await page.setViewportSize({ width: 1280, height: 420 });
    await stubPrFacts(page, () => count);
    await open(page);
    const row = page.getByTestId("tree-row").and(page.locator(`[data-session="${process.env.SWARM_E2E_GIT}"]`));
    await row.locator(".chat-title").click();
    const list = page.getByTestId("pr-list").filter({ visible: true });
    const links = list.locator("ul");

    for (count of [4, 10]) {
      if (count === 10) {
        await page.reload();
        await page.waitForFunction(() => window.__swarmReady === true);
      }
      const button = row.getByRole("button", { name: `Show ${count} open pull requests` });
      await button.scrollIntoViewIfNeeded();
      // Leave enough space above the chip for eight links, but not below it.
      await row.getByTestId("pr-chip").evaluate((el) => {
        const row = el.closest<HTMLElement>(".chat-row")!;
        row.style.top = `${332 - el.getBoundingClientRect().top}px`;
      });

      await button.evaluate((el: HTMLButtonElement) => el.click());
      await expect(list).toBeVisible();
      const chip = (await row.getByTestId("pr-chip").boundingBox())!;
      const box = (await list.boundingBox())!;

      expect(box.y).toBeGreaterThanOrEqual(8);
      expect(box.y + box.height).toBeLessThanOrEqual(chip.y + 1);
      expect(box.x).toBeGreaterThanOrEqual(8);
      expect(box.x + box.width).toBeLessThanOrEqual(1272);
      expect(await links.evaluate((el) => [el.clientHeight, el.scrollHeight]))
        .toEqual([34 * Math.min(count, 8), 34 * count]);
      await page.keyboard.press("Escape");
    }
  } finally {
    await page.unrouteAll({ behavior: "ignoreErrors" });
    restore();
  }
});

test("both PR chips open the same complete link list without selecting a chat", async ({ page }) => {
  const restore = saveSidebarState();
  const session = process.env.SWARM_E2E_GIT!;
  try {
    await stubPrFacts(page, () => choices.length);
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
    await expect(list).toHaveCSS("border-radius", "10px");
    await expect(list.getByRole("link").first()).toHaveCSS("height", "34px");
    await expect(list.locator("p")).toHaveText(/^10 open pull requests · .+/);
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
    await expect(list).toBeVisible();
    await page.mouse.move(0, 0);
    await expect(list).toHaveCount(0);
    await count(bar).click();
    await expect(list).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(count(bar)).toBeFocused();

    const button = count(bar);
    await button.click();
    await expect(list).toBeVisible();
    await button.click();
    await expect(list).toHaveCount(0);
    await expect(button).toHaveAttribute("aria-expanded", "false");

    for (const key of ["Enter", "Space"]) {
      await button.press(key);
      await expect(list).toBeVisible();
      await button.press(key);
      await expect(list).toHaveCount(0);
      await expect(button).toHaveAttribute("aria-expanded", "false");
    }

    await chip.focus();
    await chip.press("ArrowDown");
    await expect(list.getByRole("link").first()).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(chip).toBeFocused();

    const shots = resolve(import.meta.dirname, "../../tmp/shots/fix1");
    for (const width of [1280, 580, 430]) {
      await page.setViewportSize({ width, height: 800 });
      for (const [entry, target] of [["sidebar", row], ["branch", bar]] as const) {
        // Below 1024 px the rail replaces the sidebar and has no PR chip.
        if (entry === "sidebar" && width < 1024) continue;
        await count(target).scrollIntoViewIfNeeded();
        await count(target).click();

        const anchor = (await target.getByTestId("pr-chip").boundingBox())!;
        const box = (await list.boundingBox())!;
        const x = Math.max(8, Math.min(anchor.x, width - box.width - 8));
        expect(box.width).toBe(Math.min(460, width - 16));
        expect(Math.abs(box.x - x)).toBeLessThan(1);
        const gap = box.y < anchor.y ? anchor.y - box.y - box.height : box.y - anchor.y - anchor.height;
        expect(Math.abs(gap)).toBeLessThan(1);

        if (process.env.E2E_SHOTS) console.log("PR measurements:", JSON.stringify({ entry, width, chipX: anchor.x, listX: box.x, listWidth: box.width, shadow: await list.evaluate((el) => getComputedStyle(el).boxShadow) }));
        await shootThemes(page, `${shots}/pr-${entry}-${width}`);
        await page.keyboard.press("Escape");
        await expect(list).toHaveCount(0);
      }
    }
  } finally {
    await page.unrouteAll({ behavior: "ignoreErrors" });
    restore();
  }
});
