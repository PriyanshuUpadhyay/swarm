import { expect, test } from "@playwright/test";
import { resolve } from "node:path";
import { open, saveSidebarState, shootThemes } from "./lifecycle-helpers";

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
