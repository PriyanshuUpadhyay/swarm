import { expect, test, type Page } from "@playwright/test";
import { readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import type { FlowSnapshot, FlowTree } from "../src/core/flow";
import { fixtures, makeShotFolder, setupFlow, SHOTS } from "./flow-fixture";

const VIEWPORTS = [[1440, 900], [390, 844], [375, 812]];
test.beforeAll(makeShotFolder);

const nextFlowRead = (page: Page) => page.waitForResponse((response) => new URL(response.url()).pathname === "/api/flow");



test("Flow keeps the task tree and last good read when Paperclip stops answering", async ({ page }) => {
  const { url } = await setupFlow(page, true);
  const read = 1796212800;
  const longTitle = "NoBreak".repeat(30);

  const tree: FlowTree = {
    parent_issue_id: "issue-working", issue_key: "EX-11", title: `Parent ${longTitle}`, paperclip_url: null,
    lead_result: { kind: "incomplete", tasks: 2, limit: 12, reason: null },
    read_unix_secs: read, stale: false, truncated: true,
    children: [
      { issue_id: "issue-failed", issue_key: "EX-12", title: "Restore cursor", status: "blocked",
        blocked_by: [], run_id: "run-failed", paperclip_url: null },
      { issue_id: "issue-next", issue_key: "EX-16", title: `Test retries ${longTitle}`, status: "todo",
        blocked_by: [
          { issue_id: "issue-failed", issue_key: "EX-12", status: "blocked" },
          { issue_id: "cancelled-uuid", issue_key: "EX-17", status: "cancelled" },
          { issue_id: "done-uuid", issue_key: "EX-18", status: "done" },
        ], run_id: null, paperclip_url: "https://paperclip.example.invalid/EX/issues/EX-16" },
    ],
  };

  let paperclip: FlowSnapshot["paperclip"]["state"] = "ok";
  const setupError = "Check the Flow config.json file.";

  await page.route("**/api/flow", async (route) => {
    const response = await route.fetch();
    const snapshot: FlowSnapshot = await response.json();
    const source = { source: "linear", issue_id: tree.parent_issue_id, item_key: "EX-11" };
    await route.fulfill({ response, json: { ...snapshot,
      trees: [{ ...tree, stale: paperclip !== "ok" }],
      events: [
        { ...source, at_unix_secs: read - 3, sender: "Rae", action: "removed", result: "source_closed" },
        { ...source, at_unix_secs: read - 10, sender: "Kim", action: "created", result: "triggered" },
      ],
      paperclip: { state: paperclip, last_good_read_unix_secs: read,
        last_error: paperclip === "misconfigured" ? setupError : null },
    } });
  });

  await page.setViewportSize({ width: 375, height: 812 });
  await page.goto(`${url.origin}/flow${url.hash}`);
  await expect(page.getByText("Paperclip answers", { exact: true })).toBeVisible();
  const trees = page.getByRole("region", { name: "Task trees" });
  await trees.getByText("Tree incomplete · after 2 tasks", { exact: true }).click({ timeout: 2_000 });
  const tasks = trees.getByRole("region", { name: "Task tree" });

  await expect(tasks.getByText("EX-12 · needs you")).toBeVisible();
  await expect(tasks.getByText(/EX-17 · blocker cancelled/)).toBeVisible();
  await expect(tasks).not.toContainText(/EX-18|cancelled-uuid/);
  await expect(tasks).toContainText("From Linear · EX-11 · created by Kim");
  await expect(tasks).toContainText("This list is not complete.");
  await expect(page.getByRole("list", { name: "Open entries" })).toContainText("1 task waits on this");
  await expect.poll(() => trees.evaluate((el) => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
  const childRun = tasks.getByRole("link", { name: "Run run-failed" });
  await expect(childRun).toHaveAttribute("href", "#flow-run-run-failed");
  await expect(page.locator("#flow-run-run-failed")).toContainText("EX-12");
  await page.mouse.move(1, 1);
  await page.getByRole("heading", { name: "Flow", exact: true }).focus();

  paperclip = "down";
  const poll = nextFlowRead(page);
  await page.clock.runFor(5_100);
  await (await poll).finished();
  await expect(page.getByText("Paperclip does not answer", { exact: true }).and(page.locator("p > span"))).toBeVisible();
  const time = new Date(read * 1_000).toISOString();
  const lastGood = page.getByText(/Last good read/).filter({ has: page.locator("time") });
  await expect(lastGood.locator("time")).toHaveAttribute("datetime", time);
  await expect(lastGood).not.toContainText("Paperclip does not answer");
  await expect(tasks.getByText(/Last saved tree/).locator("time")).toHaveAttribute("datetime", time);
  await expect(tasks.getByText("Test retries", { exact: false })).toBeVisible();

  paperclip = "misconfigured";
  const next = nextFlowRead(page);
  await page.clock.runFor(5_100);
  await (await next).finished();
  await expect(page.getByText(setupError, { exact: true }).and(page.locator("p"))).toBeVisible();
});

test("Flow shows the example state, ignores a stale read after Mark, and supports Undo", async ({ page }) => {
  test.setTimeout(30_000);
  const { url, state } = await setupFlow(page);

  let reads = 0;
  let now = 0;
  let staleReadHeld = false;
  let releaseRead!: () => void;
  const holdRead = new Promise<void>((resolve) => { releaseRead = resolve; });
  await page.route("**/api/flow", async (route) => {
    const read = ++reads;
    const response = await route.fetch();
    if (read === 1) now = (await response.json() as FlowSnapshot).now_unix_secs;
    if (read === 2) {
      staleReadHeld = true;
      await holdRead;
    }
    await route.fulfill({ response });
  });

  await page.setViewportSize({ width: 900, height: 900 });
  await page.goto(`${url.origin}/flow${url.hash}`);
  const runs = page.getByRole("region", { name: "Runs", exact: true });
  const needs = page.getByRole("region", { name: "Needs you", exact: true });
  const heldMark = needs.getByRole("listitem").filter({ hasText: "EX-13" }).getByRole("button", { name: "Mark as handled" });
  const open = needs.getByRole("list", { name: "Open entries" });
  const failed = open.getByRole("listitem").filter({ hasText: "EX-12" });

  await expect(runs.getByText("EX-12", { exact: true })).toBeVisible();
  await expect(failed).toBeVisible();
  await expect(page.getByRole("status").getByText("Slack is down", { exact: true })).toBeVisible({ timeout: 1_000 });
  await expect(needs.getByText("Slack is down", { exact: true })).toHaveCount(0);
  const hasOverflow = () => page.evaluate(() => {
    const main = document.querySelector("main")!;
    return document.documentElement.scrollWidth > innerWidth || main.scrollWidth > main.clientWidth;
  });
  expect(await hasOverflow()).toBe(false);

  if (process.env.E2E_SHOTS) {
    for (const [width, height] of [[900, 900], ...VIEWPORTS]) {
      await page.setViewportSize({ width, height });
      expect(await hasOverflow()).toBe(false);
      for (const theme of (width >= 900 ? ["dark", "light"] : ["dark"]) as ("light" | "dark")[]) {
        await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
        await page.screenshot({ path: join(SHOTS, `flow-${theme}-${width}.png`), animations: "disabled", scale: "css" });
      }
    }

    await page.setViewportSize({ width: 900, height: 900 });
    const skip = page.getByRole("link", { name: "Skip to Flow" });
    // The WebKit test browser uses Safari's default Option-Tab navigation for links.
    await page.keyboard.press("Alt+Tab");
    await expect(skip).toBeFocused({ timeout: 1_000 });
    await page.screenshot({ path: join(SHOTS, "flow-keyboard-900.png"), animations: "disabled", scale: "css" });
    await page.keyboard.press("Enter");
    await expect(page.locator("#flow-main")).toBeFocused();
  }

  try {
    await page.clock.runFor(5_100);
    await expect.poll(() => staleReadHeld, { timeout: 1_000 }).toBe(true);
    const mark = failed.getByRole("button", { name: "Mark as handled" });
    await mark.hover();
    await mark.focus();
    await expect(mark).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(page.getByText("EX-12 marked as handled.", { exact: true })).toBeVisible();
    const undo = page.getByRole("button", { name: "Undo", exact: true });
    await expect(undo).toBeFocused({ timeout: 1_000 });
    await expect(failed).toHaveCount(0);

    const staleResponse = nextFlowRead(page);
    releaseRead();
    await (await staleResponse).finished();
    // Headless WebKit cannot Cmd+Tab. Simulate the focus event and the unfocused document.
    await undo.evaluate((button) => {
      Object.defineProperty(document, "hasFocus", { configurable: true, value: () => false });
      try {
        button.dispatchEvent(new FocusEvent("focusout", { bubbles: true }));
      } finally {
        Reflect.deleteProperty(document, "hasFocus");
      }
    });
    await page.clock.runFor(4_200);
    await expect.soft(undo).toBeFocused({ timeout: 1_000 });
    await expect(failed).toHaveCount(0);

  } finally {
    releaseRead();
  }

  const later = JSON.parse(readFileSync(join(fixtures, "runs", "run-failed.json.settled"), "utf8"));
  later.run_id = "run-failed-later";
  later.issue_key = "EX-16";
  later.settled.at_unix_secs = now;
  writeFileSync(join(state, "runs", `${later.run_id}.json.settled`), JSON.stringify(later));

  await heldMark.hover();
  await heldMark.focus();
  await expect(page.getByRole("button", { name: "Undo", exact: true })).toHaveCount(0, { timeout: 1_000 });
  const before = await heldMark.boundingBox();
  const nextPoll = nextFlowRead(page);
  await page.clock.runFor(1_000);
  await (await nextPoll).finished();
  const waiting = page.getByRole("status").filter({ hasText: "Updates will show shortly" });
  await expect(waiting).toBeVisible({ timeout: 1_000 });
  expect.soft(await heldMark.boundingBox()).toEqual(before);
  await page.mouse.move(1, 1);
  await expect.soft(waiting).toBeVisible({ timeout: 1_000 });
  await expect(heldMark).toBeFocused();
  await page.getByRole("heading", { name: "Flow", exact: true }).focus();
  await expect(runs.getByText("EX-16", { exact: true })).toBeVisible({ timeout: 1_000 });

  await needs.getByText("Handled", { exact: true }).click();
  const handled = needs.getByRole("list", { name: "Handled entries" }).getByRole("listitem").filter({ hasText: "EX-12" });
  await handled.getByRole("button", { name: "Undo", exact: true }).click();
  await expect(failed).toBeVisible();
  await expect(handled).toHaveCount(0);

  const markAgain = failed.getByRole("button", { name: "Mark as handled" });
  await markAgain.focus();
  await page.keyboard.press("Enter");
  const undoAgain = page.getByRole("listitem").filter({ hasText: "EX-12 marked as handled." }).getByRole("button", { name: "Undo", exact: true });
  await expect(undoAgain).toBeFocused({ timeout: 1_000 });
  // Some browsers give an in-page blur on a non-focusable target no related element.
  expect(await page.evaluate(() => document.hasFocus())).toBe(true);
  await undoAgain.dispatchEvent("focusout", { relatedTarget: null });
  await expect(undoAgain).toHaveCount(0, { timeout: 1_000 });
});

test("Flow keeps one live region from loading through failure and recovery", async ({ page }) => {
  const { url } = await setupFlow(page, true);
  let failRead!: () => void;
  const held = new Promise<void>((resolve) => { failRead = resolve; });
  await page.route("**/api/flow", async (route) => {
    await held;
    await route.fulfill({ status: 500, json: { error: "Flow read failed" } });
  }, { times: 1 });

  await page.goto(`${url.origin}/flow${url.hash}`);
  const summary = page.getByRole("main").getByRole("status").and(page.locator('[aria-atomic="false"]'));
  try {
    await expect.soft(summary).toHaveCount(1, { timeout: 1_000 });
    await summary.evaluateAll((regions) => { regions[0]?.setAttribute("data-initial-status", ""); });
  } finally {
    failRead();
  }

  await expect.soft(summary).toContainText("Could not load Flow.", { timeout: 1_000 });
  await expect.soft(summary).toHaveAttribute("data-initial-status", "", { timeout: 1_000 });
  const recovery = nextFlowRead(page);
  await page.clock.runFor(6_300);
  expect((await recovery).ok()).toBe(true);
  await expect(summary).toContainText("Slack is down", { timeout: 1_000 });
  await expect(summary).toHaveAttribute("data-initial-status", "", { timeout: 1_000 });
  await expect(summary).not.toContainText("Could not load Flow.");
});

test("Flow announces a new notice without moving a held Mark button", async ({ page }) => {
  test.setTimeout(15_000);
  const { url, state } = await setupFlow(page);
  await page.goto(`${url.origin}/flow${url.hash}`);

  const mark = page.getByRole("listitem").filter({ hasText: "EX-12" }).getByRole("button", { name: "Mark as handled" });
  await mark.hover();
  const before = await mark.boundingBox();
  const priorStatus = await page.getByRole("status").filter({ hasText: "Slack is down" }).elementHandle();
  const stopFile = join(state, "stopped.json");
  writeFileSync(stopFile, JSON.stringify({ at_unix_secs: Math.floor(Date.now() / 1_000), paperclip_paused: false }));
  try {
    const poll = nextFlowRead(page);
    await page.clock.runFor(5_100);
    await (await poll).finished();
    const summary = page.getByRole("status").filter({ hasText: "Slack is down" });
    const stopped = page.getByText("Flow is stopped", { exact: true }).and(page.locator("strong"));
    await expect.soft(page.getByRole("status").filter({ hasText: "Updates will show shortly" })).toBeVisible({ timeout: 1_000 });
    await expect.soft(stopped).toHaveCount(0);
    expect.soft(await mark.boundingBox()).toEqual(before);

    await page.mouse.move(1, 1);
    await expect(stopped).toBeVisible({ timeout: 1_000 });
    expect.soft(await stopped.locator("..").ariaSnapshot()).toMatch(/ ago\b/);
    expect.soft(await stopped.evaluate((title) => title.closest('[role="status"]'))).toBeNull();
    await expect(summary).toContainText("Flow is stopped");
    await expect.soft(summary).not.toContainText(/ ago\b/);
    expect(await summary.evaluate((status, prior) => status === prior, priorStatus)).toBe(true);
    expect(await stopped.evaluate((notice, target) => !!(notice.compareDocumentPosition(target) & Node.DOCUMENT_POSITION_FOLLOWING), await mark.elementHandle())).toBe(true);
  } finally {
    rmSync(stopFile, { force: true });
  }
});

test("Flow backs off failed refreshes and keeps a failed write visible on recovery", async ({ page }) => {
  test.setTimeout(15_000);
  const { url } = await setupFlow(page, true);
  let reads = 0;
  await page.route("**/api/flow", async (route) => {
    const read = ++reads;
    if (read === 2 || read === 3) await route.fulfill({ status: 500, json: { error: "Flow read failed" } });
    else await route.continue();
  });
  await page.route("**/api/flow/handled", (route) => route.fulfill({ status: 404, json: { error: "Not found" } }));
  const reports: unknown[] = [];
  await page.route("**/api/ui-error", (route) => {
    reports.push(route.request().postDataJSON());
    return route.continue();
  });

  await page.goto(`${url.origin}/flow${url.hash}`);
  const failed = page.getByRole("list", { name: "Open entries" }).getByRole("listitem").filter({ hasText: "EX-12" });
  const mark = failed.getByRole("button", { name: "Mark as handled" });
  await mark.hover();
  const before = await mark.boundingBox();
  const [failedWrite] = await Promise.all([
    page.waitForResponse("**/api/flow/handled", { timeout: 1_000 }),
    mark.click(),
  ]);
  expect(failedWrite.status()).toBe(404);

  await expect(mark).toBeEnabled({ timeout: 1_000 });
  await page.clock.runFor(50);
  const writeError = page.getByRole("alert");
  await expect(writeError).toBeVisible({ timeout: 1_000 });
  expect.soft(await mark.boundingBox()).toEqual(before);
  await expect.soft(writeError).toContainText("EX-12", { timeout: 1_000 });
  await expect.poll(() => reports, { timeout: 1_000 }).toEqual([expect.objectContaining({ text: await writeError.textContent(), page: "/flow" })]);

  await page.mouse.move(1, 1);
  await page.getByRole("heading", { name: "Flow", exact: true }).focus();

  const firstFailure = nextFlowRead(page);
  await page.clock.runFor(5_000);
  expect((await firstFailure).status()).toBe(500);
  const readError = page.getByRole("status").filter({ hasText: "Could not refresh Flow." });
  await expect(readError).toBeVisible();

  const secondFailure = nextFlowRead(page);
  await page.clock.runFor(6_300);
  expect((await secondFailure).status()).toBe(500);
  await page.clock.runFor(8_500);
  expect(reads).toBe(3);
  await expect(writeError).toBeVisible();

  const recovery = nextFlowRead(page);
  await page.clock.runFor(4_500);
  expect((await recovery).ok()).toBe(true);
  await expect(readError).toHaveCount(0);
  await expect(writeError).toBeVisible({ timeout: 1_000 });
  await expect.soft(writeError).not.toContainText("Wait for the list to refresh", { timeout: 1_000 });
  await expect(failed).toBeVisible();

  if (process.env.E2E_SHOTS) {
    for (const [width, height] of VIEWPORTS) {
      await page.setViewportSize({ width, height });
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(width);
      await page.screenshot({ path: join(SHOTS, `flow-write-error-${width}.png`), animations: "disabled", scale: "css" });
    }
  }

  await page.getByRole("button", { name: "Dismiss", exact: true }).click();
  await page.clock.runFor(300);
  await expect(writeError).toHaveCount(0, { timeout: 1_000 });
});

test("the Flow link count refreshes while closed and again on open", async ({ page }) => {
  test.setTimeout(15_000);
  const { url, state } = await setupFlow(page, true);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(`${url.origin}/flow${url.hash}`);

  const link = page.getByRole("link", { name: "Flow", exact: true });
  await expect(link).toHaveAttribute("aria-description", "3 need you");
  await page.getByTestId("home-button").click();
  await expect(page).toHaveURL(`${url.origin}/`);

  const file = join(state, "needs-you.json");
  const needs = JSON.parse(readFileSync(file, "utf8"));
  needs.push({ ...needs[0], id: "run-new:failed", run_id: "run-new", issue_id: "issue-new", issue_key: "EX-17" });
  writeFileSync(file, JSON.stringify(needs));
  await page.clock.runFor(29_999);
  await expect(link).toHaveAttribute("aria-description", "3 need you");
  await page.clock.runFor(1);
  await expect(link).toHaveAttribute("aria-description", "4 need you", { timeout: 1_000 });

  needs.pop();
  writeFileSync(file, JSON.stringify(needs));
  await link.click();
  await expect(link).toHaveAttribute("aria-description", "3 need you", { timeout: 1_000 });
});
