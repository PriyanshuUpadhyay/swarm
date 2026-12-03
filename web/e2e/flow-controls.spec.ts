import { expect, test } from "@playwright/test";
import { cpSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { STOP_TIMEOUT_MS } from "../src/core/flow-feed";
import { fixtures, makeShotFolder, setupFlow, SHOTS } from "./flow-fixture";

test.beforeAll(makeShotFolder);

test("Flow confirms owner controls and keeps an unverified wake parked", async ({ page }) => {
  const { url, state } = await setupFlow(page);
  const stopped = join(state, "stopped.json");
  const claims = join(state, "stop-claims");
  const working = join(state, "runs", "run-working.json");
  const settled = `${working}.settled`;
  writeFileSync(stopped, '{"at_unix_secs":1}');
  const needs = join(state, "needs-you.json");
  const entries = JSON.parse(readFileSync(needs, "utf8"));
  const unknownEntry = JSON.parse(readFileSync(join(fixtures, "stage1", "wake-unknown.json"), "utf8"));
  entries.push(unknownEntry, { ...unknownEntry, id: "run-working:source_closed", kind: "source_closed",
    run_id: "run-working", cause: "Source canceled" });
  writeFileSync(needs, JSON.stringify(entries));

  try {
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(`${url.origin}/flow${url.hash}`);
    const unknown = page.getByRole("listitem").filter({ hasText: "linear:unknown-delivery" });
    await expect(unknown.getByRole("button", { name: "Mark as handled" })).toHaveCount(0);
    await unknown.getByRole("button", { name: "Resolve" }).click();
    const resolveDialog = page.getByRole("dialog", { name: "Resolve wake" });
    await expect(resolveDialog.getByText("This item stays parked.", { exact: false })).toBeVisible();
    await expect(resolveDialog.getByRole("button", { name: "Free this item" })).toHaveCount(0);
    const cancel = resolveDialog.getByRole("button", { name: "Cancel" });
    await cancel.click();

    let releaseOffer!: () => void;
    const offer = new Promise<void>((done) => { releaseOffer = done; });
    let attempts = 0;
    await page.route("**/api/flow/resolve**", async (route) => {
      if (route.request().method() === "GET") {
        await offer;
        return route.fulfill({ json: { choice: "no_run" } });
      }
      return route.fulfill(attempts++ === 0 ? { status: 503, json: {} }
        : { status: 409, json: { error: "Paperclip no longer offers this choice. This item stays parked." } });
    });

    await unknown.getByRole("button", { name: "Resolve" }).click();
    await expect(resolveDialog.getByText("Checking Paperclip…")).toBeVisible();
    const cancelBefore = await cancel.boundingBox();
    releaseOffer();
    const free = resolveDialog.getByRole("button", { name: "Free this item" });
    await expect(free).toBeEnabled();
    expect(await cancel.boundingBox()).toEqual(cancelBefore);
    await free.click();
    await expect(resolveDialog.getByRole("alert")).toHaveText("Flow is busy. Try again.");
    await expect(free).toBeEnabled();

    await free.click();
    await expect(resolveDialog.getByRole("alert")).toContainText("This item stays parked.");
    await expect(free).toBeDisabled();
    await cancel.click();

    await page.getByRole("button", { name: "Turn on flow…" }).click();
    await page.getByRole("dialog", { name: "Turn on flow?" }).getByRole("button", { name: "Turn on flow", exact: true }).click();
    await expect(page.getByRole("button", { name: "Turn on flow…" })).toHaveCount(0);
    await expect(page.getByText("Paperclip resume skipped: no company configured", { exact: true })).toBeVisible();

    const closure = page.getByRole("list", { name: "Open entries" }).getByRole("listitem").filter({ hasText: "Source canceled" });
    let stopRequests = 0;
    await page.route("**/api/flow/stop-run", (route) => {
      if (++stopRequests === 1) {
        return route.fulfill({ status: 409, json: { code: "no_open_source_closure" } });
      }
      mkdirSync(claims, { recursive: true });
      writeFileSync(join(claims, "run-working.json"), '{"at_unix_secs":1}');
      return route.fulfill({ status: 409, json: { code: "stop_not_proved" } });
    });

    await closure.getByRole("button", { name: "Stop…", exact: true }).click();
    const stopRun = page.getByRole("dialog", { name: "Stop this run?" });
    await expect(stopRun.getByRole("button", { name: "Cancel" })).toBeFocused();
    await stopRun.getByRole("button", { name: "Cancel" }).click();
    expect(stopRequests).toBe(0);
    await closure.getByRole("button", { name: "Stop…", exact: true }).click();
    await stopRun.getByRole("button", { name: "Stop", exact: true }).click();
    await expect(stopRun.getByRole("alert")).toContainText("no longer has an open source closure");
    await stopRun.getByRole("button", { name: "Stop", exact: true }).click();
    await expect(stopRun.getByRole("alert")).toContainText("Could not confirm this run stopped");
    await stopRun.getByRole("button", { name: "Cancel" }).click();
    await expect(closure).toBeVisible();
    await expect(closure.getByRole("button", { name: "Keep working" })).toHaveCount(0);
    await expect(closure.getByRole("button", { name: "Mark as handled" })).toHaveCount(0);

    const run = JSON.parse(readFileSync(working, "utf8"));
    run.settled = { outcome: "stopped", cause: "owner stop", command_result: "stopped", at_unix_secs: run.start_unix_secs };
    writeFileSync(settled, JSON.stringify(run));
    rmSync(working);

    const stop = page.getByRole("button", { name: "Stop everything…" });
    await stop.click();
    const stopDialog = page.getByRole("dialog", { name: "Stop everything?" });
    await expect(stopDialog.getByRole("button", { name: "Cancel" })).toBeFocused();
    expect((await stopDialog.boundingBox())?.width).toBeLessThan(390);
    await expect(stopDialog).not.toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
    if (process.env.E2E_SHOTS) {
      await page.screenshot({ path: join(SHOTS, "flow-stop-confirm-390.png"), animations: "disabled", scale: "css" });
    }
    await stopDialog.getByRole("button", { name: "Cancel" }).click();
    await expect(stop).toBeFocused();
    await stop.click();
    await stopDialog.getByRole("button", { name: "Stop everything", exact: true }).click();
    await expect(page.getByRole("button", { name: "Turn on flow…" })).toBeVisible();
    expect(JSON.parse(readFileSync(stopped, "utf8")).paperclip_paused).toBe(false);

    await expect(closure.getByRole("button", { name: "Keep working" })).toHaveCount(0);
    await closure.getByRole("button", { name: "Mark as handled" }).click();
    await expect(closure).toHaveCount(0);
  } finally {
    rmSync(stopped, { force: true });
    rmSync(settled, { force: true });
    rmSync(claims, { recursive: true, force: true });
  }
});

test("Flow explains why an entry cannot be handled", async ({ page }) => {
  const { url } = await setupFlow(page);
  await page.goto(`${url.origin}/flow${url.hash}`);

  const mark = page.getByRole("list", { name: "Open entries" }).getByRole("button", { name: "Mark as handled" }).first();
  for (const [code, message] of [
    ["wake_unknown", "Only Resolve can close an unknown wake."],
    ["superseded", "This change cannot be made."],
  ]) {
    await page.route("**/api/flow/handled", (route) => route.fulfill({ status: 409, json: { code } }), { times: 1 });
    await mark.click();
    await expect(page.getByRole("alert").filter({ hasText: message })).toBeVisible();
  }
});

test("Flow refreshes a partial Stop after a busy response", async ({ page }) => {
  const { url, state } = await setupFlow(page, true);
  const stopped = join(state, "stopped.json");
  await page.goto(`${url.origin}/flow${url.hash}`);
  await page.getByRole("button", { name: "Stop everything…" }).click();
  const dialog = page.getByRole("dialog", { name: "Stop everything?" });

  await page.route("**/api/flow/stop", (route) => {
    cpSync(join(fixtures, "stage1", "stopped.json"), stopped);
    return route.fulfill({ status: 503, json: { error: "Flow is busy. Try again." } });
  });

  try {
    // Polling is paused, so this read must follow the busy response.
    const [response] = await Promise.all([
      page.waitForResponse(
        (res) => new URL(res.url()).pathname === "/api/flow" && res.request().method() === "GET",
        { timeout: 3_000 },
      ),
      dialog.getByRole("button", { name: "Stop everything", exact: true }).click(),
      expect(dialog.getByRole("alert")).toHaveText("Flow is busy. Try again."),
    ]);
    expect((await response.json()).stopped).not.toBeNull();
  } finally {
    rmSync(stopped, { force: true });
  }
});

test("Flow reads state immediately after the Stop reply times out", async ({ page }) => {
  const { url, state } = await setupFlow(page, true);
  const stopped = join(state, "stopped.json");
  await page.goto(`${url.origin}/flow${url.hash}`);

  await page.evaluate((stopTimeout) => {
    const original = AbortSignal.timeout;
    const deadline = new AbortController();
    AbortSignal.timeout = (ms) => ms === stopTimeout ? deadline.signal : original(ms);
    document.addEventListener("test-stop-deadline", () => deadline.abort(), { once: true });
  }, STOP_TIMEOUT_MS);

  let markSent!: () => void;
  let releaseStop!: () => void;
  const sent = new Promise<void>((resolve) => { markSent = resolve; });
  const wait = new Promise<void>((resolve) => { releaseStop = resolve; });
  await page.route("**/api/flow/stop", async (route) => {
    cpSync(join(fixtures, "stage1", "stopped.json"), stopped);
    markSent();
    await wait;
    await route.abort().catch(() => {});
  });

  try {
    await page.getByRole("button", { name: "Stop everything…" }).click();
    const dialog = page.getByRole("dialog", { name: "Stop everything?" });
    await dialog.getByRole("button", { name: "Stop everything", exact: true }).click();
    await sent;

    // The browser clock is paused, so the periodic poll cannot satisfy this assertion.
    const [response] = await Promise.all([
      page.waitForResponse(
        (res) => new URL(res.url()).pathname === "/api/flow" && res.request().method() === "GET",
        { timeout: 3_000 },
      ),
      page.evaluate(() => { document.dispatchEvent(new Event("test-stop-deadline")); }),
      expect(dialog.getByRole("alert")).toContainText("Could not confirm the action"),
    ]);
    expect((await response.json()).stopped).not.toBeNull();
  } finally {
    releaseStop();
    rmSync(stopped, { force: true });
  }
});
