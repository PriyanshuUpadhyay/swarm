import { expect, test, type Page } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { readFileSync, rmSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import type { Snapshot } from "../src/core/api";
import { api, fixtureSql, mockRunCatalog, open, patchTreePrefs, readTree, saveSidebarState, shootThemes, token, server } from "./lifecycle-helpers";

const refusal = "Wait for the current reply to finish, or stop it before switching model.";
const pane = "fixture-limit";
const warning = readFileSync(resolve(import.meta.dirname, "../../tests/fixtures/screens/claude-usage-limit.txt"), "utf8");
const sql = (value: string) => `'${value.replaceAll("'", "''")}'`;

function quotaChat(screen: string, provider = "claude") {
  const home = process.env.SWARM_E2E_HOME!;
  const cwd = join(process.env.SWARM_E2E_DIR!, "ws-live");
  const path = join(home, `screen-${pane}`);
  const adapter = join(home, ".swarm", "adapters", "tmux-swarm.conf");
  const oldAdapter = readFileSync(adapter, "utf8");
  const oldSidebar = saveSidebarState();

  const chair = randomUUID();
  const session = execFileSync(process.env.SWARM_E2E_SWARM!, ["session", "new", "lane", "--chair", `${provider}:${chair}`], {
    cwd, encoding: "utf8", env: { PATH: process.env.PATH, HOME: home, SWARM_HOME: home, SWARM_ADAPTER: "tmux-swarm" },
  }).trim().split("\n").at(-1)!;

  const log = join(cwd, `${chair}.jsonl`);
  const at = new Date().toISOString();
  writeFileSync(log, [
    { type: "user", uuid: "request", sessionId: chair, timestamp: at, message: { role: "user", content: "Show the report" } },
    { type: "system", subtype: "turn_duration", durationMs: 2000, uuid: "end", sessionId: chair, timestamp: at },
  ].map((line) => JSON.stringify(line)).join("\n") + "\n");

  fixtureSql(`UPDATE session SET chair_log = ${sql(log)} WHERE id = ${sql(session)};
    INSERT INTO agent (id, session_id, role, provider, pane_id, model, account, log, created_at)
    VALUES ('orchestrator', ${sql(session)}, 'orchestrator', ${sql(provider)}, '${pane}', 'sonnet', 'old', ${sql(log)}, unixepoch());`);
  writeFileSync(path, screen);
  writeFileSync(adapter, oldAdapter.replace(/^list = /m, `list = [ -e "$HOME/closed-${pane}" ] || printf '${pane} sh\\n'; `));

  return { session, showScreen: (rows: string) => writeFileSync(path, rows), restore: () => {
    fixtureSql(`DELETE FROM agent WHERE session_id = ${sql(session)}; DELETE FROM session WHERE id = ${sql(session)};`);
    rmSync(join(home, `closed-${pane}`), { force: true });
    rmSync(join(home, ".swarm", "runs", session), { recursive: true, force: true });
    rmSync(log, { force: true });
    rmSync(path, { force: true });
    writeFileSync(adapter, oldAdapter);
    oldSidebar();
  } };
}

const onSwitch = (page: Page) => page.waitForResponse((res) => res.url().endsWith("/api/chat/continue") && res.request().method() === "POST");

test("a proved limit offers the existing picker and can switch a screen-working chat with an ended log", async ({ page }) => {
  const { session, restore } = quotaChat(warning);
  try {
    await mockRunCatalog(page, {
      providers: [{ id: "claude", accounts: true }, { id: "codex", accounts: true }],
      models: (cli) => cli === "claude" ? [{ id: "sonnet", label: "Sonnet" }] : [{ id: "other", label: "Other model" }],
      accounts: [{ name: "old", email: null }],
    });
    await patchTreePrefs(page, (prefs) => { prefs.switchCarry = "summary"; });
    await open(page);
    const row = page.getByTestId("tree-row").and(page.locator(`[data-session="${session}"]`));
    await row.click();
    const line = page.getByTestId("chat-status-line");
    await expect(line.getByRole("status")).toHaveText("Waiting for the limit · resets 18:00 (Asia/Bangkok)");
    await expect(row.getByText("waiting", { exact: true })).toBeVisible();

    const tree = await readTree();
    expect(tree.sections.filter((section) => section.kind === "needs-you").flatMap((section) => section.rows).some((r) => r.selection?.chat === session)).toBe(false);
    expect(tree.sections.flatMap((section) => section.rows).find((r) => r.selection?.chat === session)?.status).toBe("working");
    await expect(page.getByTestId("tab").and(page.locator(`[data-session="${session}"]`)).getByRole("img", { name: "working", exact: true })).toBeVisible();

    await expect(page.getByTestId("transcript").getByText("Show the report")).toBeVisible();
    await expect(page.getByTestId("transcript").getByText("Waiting for the limit")).toHaveCount(0);
    expect((await api<Snapshot>("/api/snapshot")).agents[session][0]).toMatchObject({ state: "working", usage_limit: { reset_label: "18:00 (Asia/Bangkok)" } });

    const shots = resolve(import.meta.dirname, "../../tmp/shots/fix1");
    const size = page.viewportSize()!;
    const actions = [line.getByRole("button", { name: "Switch account" }), line.getByRole("button", { name: "Switch model" })];
    const composer = page.getByTestId("composer-box");
    const measured = [];
    for (const width of [580, 320, 1280]) {
      await page.setViewportSize({ width, height: 800 });
      const boxes = [];
      for (const item of [composer, ...actions]) {
        await item.scrollIntoViewIfNeeded();
        const box = (await item.boundingBox())!;
        expect(box.x).toBeGreaterThanOrEqual(0);
        expect(box.x + box.width).toBeLessThanOrEqual(width);
        boxes.push(box);
      }
      measured.push({ width, composerRight: boxes[0].x + boxes[0].width, actions: boxes.slice(1) });
      if (width !== 320) await shootThemes(page, join(shots, `usage-limit-${width}`));
    }
    await page.setViewportSize(size);
    await expect(row.locator(".chat-mark .needs-dot")).toBeVisible();
    const style = await actions[0].evaluate((el) => {
      const css = getComputedStyle(el);
      return { font: css.fontSize, color: css.color, muted: getComputedStyle(el.parentElement!).color, weight: css.fontWeight };
    });
    expect(style).toMatchObject({ font: "12px", weight: "400", color: style.muted });
    if (process.env.E2E_SHOTS) {
      const dark = await actions[0].evaluate((el) => {
        document.documentElement.dataset.theme = "dark";
        const color = getComputedStyle(el).color;
        delete document.documentElement.dataset.theme;
        return color;
      });
      console.log("Quota measurements:", JSON.stringify({ style, dark, widths: measured }));
    }

    const bodies: Record<string, unknown>[] = [];
    await page.route("**/api/chat/continue", async (route) => {
      bodies.push(route.request().postDataJSON());
      await route.fulfill({ json: { session } });
    });
    const picker = page.getByTestId("run-popover");
    await line.getByRole("button", { name: "Switch model" }).click();
    await expect(picker.getByTestId("run-query")).toBeFocused();
    expect(bodies).toHaveLength(0);
    await picker.getByRole("button", { name: "Codex", exact: true }).click();
    const other = picker.getByRole("button", { name: /Other model/ }).first();
    await other.hover();
    await expect(picker.getByTestId("run-outcome")).toContainText("the chat text in a file");
    await other.click();
    await expect.poll(() => bodies).toMatchObject([{ old_session: session, provider: "codex", carry: "file" }]);
    await expect(picker).toBeHidden();
    await page.unroute("**/api/chat/continue");

    await line.getByRole("button", { name: "Switch account" }).click();
    await expect(picker.getByTestId("run-account")).toBeFocused();
    expect(bodies).toHaveLength(1);
    const reply = onSwitch(page);
    await picker.getByRole("button", { name: "CLI default" }).click();
    const res = await reply;
    expect(res.request().postDataJSON()).toMatchObject({ old_session: session, provider: "claude", model: "sonnet", carry: "resume" });
    expect(res.status(), await res.text()).toBe(200);
    expect(await res.json()).toMatchObject({ session });
  } finally {
    await page.unrouteAll({ behavior: "ignoreErrors" });
    restore();
  }
});

test("a Codex limit without a reset still shows both actions", async ({ page }) => {
  const { session, restore } = quotaChat("■ You’ve hit your usage limit. Try again later.\n\n› Ask Codex to do anything", "codex");
  try {
    await open(page);
    await page.getByTestId("tree-row").and(page.locator(`[data-session="${session}"]`)).click();
    const line = page.getByTestId("chat-status-line");
    await expect(line.getByRole("status")).toHaveText("Waiting for the limit");
    for (const name of ["Switch account", "Switch model"]) await expect(line.getByRole("button", { name })).toBeVisible();
    await shootThemes(page, resolve(import.meta.dirname, "../../tmp/shots/fix1/usage-limit-no-reset"));
  } finally {
    restore();
  }
});

test("an idle chair does not get a Stop action when its limit clears with the picker open", async ({ page }) => {
  const { session, showScreen, restore } = quotaChat(warning);
  try {
    await open(page);
    await page.getByTestId("tree-row").and(page.locator(`[data-session="${session}"]`)).click();
    await page.getByRole("button", { name: "Switch model" }).click();
    const picker = page.getByTestId("run-popover");
    await expect(picker).toBeVisible();
    showScreen(readFileSync(resolve(import.meta.dirname, "../../tests/fixtures/screens/claude-idle.txt"), "utf8"));
    await expect(picker.getByTestId("run-outcome")).toHaveText("This limit no longer allows a switch.");
    await expect(page.getByRole("button", { name: "Stop", exact: true })).toHaveCount(0);
  } finally {
    restore();
  }
});

test("the real switch route still refuses a working screen without a proved limit", async ({ page }) => {
  const { session, restore } = quotaChat(warning.replace("You've hit your limit · resets 6pm (Asia/Bangkok)", "Still writing the report"));
  try {
    await open(page);
    await expect.poll(async () => (await api<Snapshot>("/api/snapshot")).agents[session]?.[0]?.state).toBe("working");
    const res = await page.request.post(`${server().origin}/api/chat/continue`, {
      headers: { Authorization: `Bearer ${token()}` },
      data: { old_session: session, provider: "claude", model: "sonnet", carry: "resume" },
    });
    expect(res.status()).toBe(409);
    expect(await res.json()).toEqual({ error: refusal });
  } finally {
    restore();
  }
});
