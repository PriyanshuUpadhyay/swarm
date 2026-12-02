import { expect, test } from "@playwright/test";
import { cpSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import type { FlowSnapshot } from "../src/core/flow";

const fixtures = resolve(import.meta.dirname, "../../paperclip-flow/tests/fixtures/state");

test("Flow shows the example state, ignores a stale read after Mark, and supports Undo", async ({ page }) => {
  test.setTimeout(30_000);
  const url = new URL(process.env.SWARM_SERVE_URL!);
  const state = join(process.env.SWARM_E2E_HOME!, ".swarm", "flow");
  cpSync(fixtures, state, { recursive: true });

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

  await page.clock.install();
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
    const shots = resolve(import.meta.dirname, "../../tmp/shots");
    mkdirSync(shots, { recursive: true });
    for (const [width, height] of [[900, 900], [1440, 900], [390, 844], [375, 812]]) {
      await page.setViewportSize({ width, height });
      expect(await hasOverflow()).toBe(false);
      for (const theme of (width >= 900 ? ["dark", "light"] : ["dark"]) as ("light" | "dark")[]) {
        await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
        await page.screenshot({ path: join(shots, `flow-${theme}-${width}.png`), animations: "disabled", scale: "css" });
      }
    }

    await page.setViewportSize({ width: 900, height: 900 });
    const skip = page.getByRole("link", { name: "Skip to Flow" });
    // The WebKit test browser uses Safari's default Option-Tab navigation for links.
    await page.keyboard.press("Alt+Tab");
    await expect(skip).toBeFocused({ timeout: 1_000 });
    await page.screenshot({ path: join(shots, "flow-keyboard-900.png"), animations: "disabled", scale: "css" });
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
    const staleResponse = page.waitForResponse((response) => new URL(response.url()).pathname === "/api/flow");
    releaseRead();
    await (await staleResponse).finished();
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
  const before = await heldMark.boundingBox();
  const nextPoll = page.waitForResponse((response) => new URL(response.url()).pathname === "/api/flow");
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
});

test("Flow announces a new notice without moving a held Mark button", async ({ page }) => {
  test.setTimeout(15_000);
  const url = new URL(process.env.SWARM_SERVE_URL!);
  const state = join(process.env.SWARM_E2E_HOME!, ".swarm", "flow");
  cpSync(fixtures, state, { recursive: true });
  await page.clock.install();
  await page.goto(`${url.origin}/flow${url.hash}`);

  const mark = page.getByRole("listitem").filter({ hasText: "EX-12" }).getByRole("button", { name: "Mark as handled" });
  await mark.hover();
  const before = await mark.boundingBox();
  const priorStatus = await page.getByRole("status").filter({ hasText: "Slack is down" }).elementHandle();
  const stopFile = join(state, "stopped.json");
  writeFileSync(stopFile, JSON.stringify({ at_unix_secs: Math.floor(Date.now() / 1_000) }));
  try {
    const poll = page.waitForResponse((response) => new URL(response.url()).pathname === "/api/flow");
    await page.clock.runFor(5_100);
    await (await poll).finished();
    const stopped = page.getByRole("status").getByText("Flow is stopped", { exact: true });
    await expect.soft(page.getByRole("status").filter({ hasText: "Updates will show shortly" })).toBeVisible({ timeout: 1_000 });
    await expect.soft(stopped).toHaveCount(0);
    expect.soft(await mark.boundingBox()).toEqual(before);

    await page.mouse.move(1, 1);
    await expect(stopped).toBeVisible({ timeout: 1_000 });
    expect(await stopped.evaluate((notice, prior) => notice.closest('[role="status"]') === prior, priorStatus)).toBe(true);
    expect(await stopped.evaluate((notice) => !!(notice.compareDocumentPosition(document.querySelector("[data-flow-need-action]")!) & Node.DOCUMENT_POSITION_FOLLOWING))).toBe(true);
  } finally {
    rmSync(stopFile, { force: true });
  }
});

test("Flow backs off failed refreshes and keeps a failed write visible on recovery", async ({ page }) => {
  test.setTimeout(15_000);
  const url = new URL(process.env.SWARM_SERVE_URL!);
  cpSync(fixtures, join(process.env.SWARM_E2E_HOME!, ".swarm", "flow"), { recursive: true });
  let reads = 0;
  await page.route("**/api/flow", async (route) => {
    const read = ++reads;
    if (read === 2 || read === 3) await route.fulfill({ status: 500, json: { error: "Flow read failed" } });
    else await route.continue();
  });
  await page.route("**/api/flow/handled", (route) => route.fulfill({ status: 409, json: { error: "Superseded" } }));

  const start = new Date("2026-12-02T12:00:00Z");
  await page.clock.install({ time: start });
  await page.clock.pauseAt(new Date(start.getTime() + 1_000));
  await page.goto(`${url.origin}/flow${url.hash}`);
  const failed = page.getByRole("list", { name: "Open entries" }).getByRole("listitem").filter({ hasText: "EX-12" });
  await failed.getByRole("button", { name: "Mark as handled" }).click();
  await page.mouse.move(1, 1);
  await page.getByRole("heading", { name: "Flow", exact: true }).focus();
  const writeError = page.getByRole("alert").filter({ hasText: "A newer run replaced this entry" });
  await expect(writeError).toBeVisible();

  const nextPoll = () => page.waitForResponse((response) => new URL(response.url()).pathname === "/api/flow");
  const firstFailure = nextPoll();
  await page.clock.runFor(5_000);
  expect((await firstFailure).status()).toBe(500);
  const readError = page.getByText("Could not refresh Flow.", { exact: false });
  await expect(readError).toBeVisible();

  const secondFailure = nextPoll();
  await page.clock.runFor(6_300);
  expect((await secondFailure).status()).toBe(500);
  await page.clock.runFor(8_500);
  expect(reads).toBe(3);
  await expect(writeError).toBeVisible();

  const recovery = nextPoll();
  await page.clock.runFor(4_500);
  expect((await recovery).ok()).toBe(true);
  await expect(readError).toHaveCount(0);
  await expect(writeError).toBeVisible({ timeout: 1_000 });
  await expect(failed).toBeVisible();
  await writeError.getByRole("button", { name: "Dismiss" }).click();
  await expect(writeError).toHaveCount(0);
});

test("the Flow link count refreshes while closed and again on open", async ({ page }) => {
  test.setTimeout(15_000);
  const url = new URL(process.env.SWARM_SERVE_URL!);
  const state = join(process.env.SWARM_E2E_HOME!, ".swarm", "flow");
  cpSync(fixtures, state, { recursive: true });
  const start = new Date("2026-12-02T12:00:00Z");
  await page.clock.install({ time: start });
  await page.clock.pauseAt(new Date(start.getTime() + 1_000));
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
