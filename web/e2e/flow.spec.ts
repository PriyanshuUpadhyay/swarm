import { expect, test } from "@playwright/test";
import { cpSync, mkdirSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import type { FlowSnapshot } from "../src/core/flow";

const fixtures = resolve(import.meta.dirname, "../../paperclip-flow/tests/fixtures/state");

test("Flow shows the example state, ignores a stale read after Mark, and supports Undo", async ({ page }) => {
  test.setTimeout(30_000);
  const url = new URL(process.env.SWARM_SERVE_URL!);
  // A web-only worktree can supply a wire fixture. Joined e2e always uses the real API by default.
  const stubPath = process.env.E2E_FLOW_STUB;
  const stub: FlowSnapshot | null = stubPath ? JSON.parse(readFileSync(stubPath, "utf8")) : null;
  if (stub) {
    await page.route("**/api/flow/handled", async (route) => {
      const { id, handled } = route.request().postDataJSON();
      const entry = stub.needs!.find((need) => need.id === id)!;
      entry.handled_unix_secs = handled ? stub.now_unix_secs : null;
      await route.fulfill({ json: stub });
    });
  } else {
    cpSync(fixtures, join(process.env.SWARM_E2E_HOME!, ".swarm", "flow"), { recursive: true });
  }

  let reads = 0;
  let staleReadHeld = false;
  let releaseRead!: () => void;
  const holdRead = new Promise<void>((resolve) => { releaseRead = resolve; });
  await page.route("**/api/flow", async (route) => {
    const read = ++reads;
    const reply = stub ? { json: structuredClone(stub) } : { response: await route.fetch() };
    if (read === 2) {
      staleReadHeld = true;
      await holdRead;
    }
    await route.fulfill(reply);
  });

  await page.clock.install();
  await page.setViewportSize({ width: 900, height: 900 });
  await page.goto(`${url.origin}/flow${url.hash}`);
  const runs = page.getByRole("region", { name: "Runs", exact: true });
  const needs = page.getByRole("region", { name: "Needs you", exact: true });
  const open = needs.getByRole("list", { name: "Open entries" });
  const failed = open.getByRole("listitem").filter({ hasText: "EX-12" });
  await expect(runs.getByText("EX-12", { exact: true })).toBeVisible();
  await expect(failed).toBeVisible();
  await expect(page.getByText("Slack is down", { exact: true })).toBeVisible();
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
    await failed.getByRole("button", { name: "Mark as handled" }).click();
    await expect(page.getByText("EX-12 marked as handled.", { exact: true })).toBeVisible();
    await expect(failed).toHaveCount(0);
    await page.getByRole("heading", { name: "Flow", exact: true }).click();
    const staleResponse = page.waitForResponse((response) => new URL(response.url()).pathname === "/api/flow");
    releaseRead();
    await (await staleResponse).finished();
    await page.clock.runFor(100);
    await expect(failed).toHaveCount(0);
  } finally {
    releaseRead();
  }

  await needs.getByText("Handled", { exact: true }).click();
  const handled = needs.getByRole("list", { name: "Handled entries" }).getByRole("listitem").filter({ hasText: "EX-12" });
  await handled.getByRole("button", { name: "Undo", exact: true }).click();
  await expect(failed).toBeVisible();
  await expect(handled).toHaveCount(0);
});
