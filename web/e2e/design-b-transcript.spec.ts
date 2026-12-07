import { expect, test, type App } from "./app";
import { paint, captureThemes, mockRows, mockStream, open, row, rows, streamFrame, waitFrames } from "./ux-helpers";
import type { Block, Inline, Snapshot } from "../src/core/api";

const lines = (last: string) => Array.from({ length: 16 }, (_, i) => i === 15 ? last : `Check result ${i + 1}`).join("\n");

async function queuedChat(app: App, initial: string[]) {
  const page = app.page;
  const session = process.env.SWARM_E2E_LIVE!;
  let texts = initial;
  let version = 1;
  await mockStream(page, "queued-chat");
  await page.route("**/api/snapshot", async (route) => {
    const snapshot = await (await route.fetch()).json() as Snapshot;
    snapshot.version = version;
    const chair = snapshot.agents[session].find((agent) => agent.id === "orchestrator")!;
    chair.queue = texts.map((text, i) => ({ id: `queue-${i}`, text, mode: "steering", detail: "Steering" }));
    await route.fulfill({ json: snapshot });
  });

  await mockRows(page, [row("before-queue", "Last reply")]);
  await open(app);
  return async (next: string[]) => {
    texts = next;
    await streamFrame(page, "snapshot", { version: ++version });
  };
}

test("the next queued message does not inherit Show all", async ({ page, app }) => {
  const first = "First queued message";
  const next = "Next queued message";
  const queued = (id: number) => page.getByTestId("row").and(page.locator(`[data-id="queue-${id}"]`));

  try {
    const update = await queuedChat(app, [lines(first), lines(next)]);
    const show = queued(0).getByRole("button", { name: "Show all", exact: true });
    await show.click();
    await expect(queued(0)).toContainText(first);

    await update([lines(next)]);
    await expect(queued(1)).toHaveCount(0);
    await expect(show).toBeVisible({ timeout: 2_000 });
    await expect(queued(0)).not.toContainText(next);
  } finally {
    await page.unrouteAll({ behavior: "ignoreErrors" });
  }
});

test("Show all stays open when another message is queued", async ({ page, app }) => {
  const last = "The original queued message ends here.";
  const first = page.locator('[data-id="queue-0"]');
  try {
    const update = await queuedChat(app, [lines(last)]);
    await first.getByRole("button", { name: "Show all", exact: true }).click();
    await expect(first).toContainText(last);

    await update([lines(last), "Newly queued text"]);
    await expect(page.locator('[data-id="queue-1"]')).toContainText("Newly queued text");
    await expect(first).toContainText(last, { timeout: 2_000 });
    await captureThemes(page, first, "queue-keeps-open");
  } finally {
    await page.unrouteAll({ behavior: "ignoreErrors" });
  }
});

test("typing the first draft letter does not move the next queued row", async ({ page, app }) => {
  const hint = page.locator('[data-id="queue-0"]').getByText("to edit queued messages");
  const editor = page.getByTestId("composer");
  try {
    await queuedChat(app, ["First queued text", "Next queued text"]);
    const distance = () => page.locator('[data-kind="queued"]').evaluateAll(([first, next]) =>
      next.getBoundingClientRect().top - first.getBoundingClientRect().top);
    await expect(hint).toBeVisible();
    const before = await distance();

    await editor.fill("a");
    await expect(hint).toBeHidden({ timeout: 2_000 });
    // The virtual list updates row positions after its resize observer runs.
    await page.evaluate(() => new Promise<void>((done) => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
    expect(await distance()).toBeCloseTo(before, 1);
    await captureThemes(page, page.getByTestId("transcript"), "queue-draft-spacing");
  } finally {
    await editor.fill("");
    await page.unrouteAll({ behavior: "ignoreErrors" });
  }
});

for (const place of ["away", "bottom"] as const) {
  test(`a kept Find hit does not move the reader (${place})`, async ({ page, app }) => {
    const items = Array.from({ length: 40 }, (_, i) => row(`a${i + 1}`, i === 19 ? "unique needle" : `Paragraph ${i} ${"Some long ordinary text. ".repeat(32)}`));
    const transcript = page.getByTestId("transcript");
    const position = () => transcript.evaluate((el, where) => where === "bottom"
      ? el.scrollHeight - el.clientHeight - el.scrollTop : el.scrollTop, place);

    try {
      await mockStream(page, "find-does-not-follow");
      await mockRows(page, items, 0, {}, { a20: [{ f: "text" }] });
      await open(app);
      await page.keyboard.press("Meta+f");
      await page.getByTestId("find-input").fill("unique needle");
      await expect.poll(() => page.evaluate(() => String(CSS.highlights.get("find-current")?.values().next().value))).toBe("unique needle");

      const limit = place === "bottom" ? 8 : await position() - 500;
      await transcript.hover();
      await expect.poll(async () => {
        await page.mouse.wheel(0, place === "bottom" ? 20_000 : -2_000);
        await waitFrames(page);
        return position();
      }, { timeout: 3_000 }).toBeLessThan(limit);

      const before = await position();
      expect(before).toBeLessThan(limit);
      await streamFrame(page, "rows", {
        key: `${process.env.SWARM_E2E_LIVE!}:chair`,
        upsert: rows([row("a41", "Another unique needle")], 0, {}, { a41: [{ f: "text" }] }).rows,
        end_offset: 501,
      });
      await expect(page.getByTestId("find-count")).toContainText("of 2");
      await waitFrames(page, 3);
      expect(Math.abs(await position() - before)).toBeLessThan(5);

      if (place === "away") {
        await expect.poll(() => page.evaluate(() => ["find-matches", "find-current"].map((name) => CSS.highlights.get(name)?.size))).toEqual([0, 0]);
      }
    } finally {
      await page.unrouteAll({ behavior: "ignoreErrors" });
    }
  });
}

test("Find completes an Enter step when its match reply arrives before the next frame", async ({ page, app }) => {
  const tool = row("a20", "", "toolUse");
  const target = 14;
  const output = Array.from({ length: 80 }, (_, i) => i === target || i === 70 ? `Needle ${i}` : `Output ${i}`).join("\n");
  const preview = "find-step-output";
  tool.tool = { name: "Bash", input: {}, state: "finished", header_title: "Read results", output: {
    id: preview, text: output, full_lines: 80, full_bytes: output.length, hidden_lines: 0,
  } };
  const items = Array.from({ length: 40 }, (_, i) => i === 19 ? tool : row(`a${i + 1}`, `Reply ${i + 1}`));
  let hold = false;
  let release!: () => void;
  const held = new Promise<void>((done) => { release = done; });
  let entered!: () => void;
  const requested = new Promise<void>((done) => { entered = done; });

  await page.clock.install();
  await mockStream(page, "find-step-reply");
  await mockRows(page, items, 0, {}, { a20: [{ f: "tool.output.text", p: preview }] });
  await page.route("**/api/rows", async (route) => {
    if (!hold || route.request().method() !== "POST") return route.continue();
    const response = await route.fetch();
    entered();
    await held;
    await route.fulfill({ response });
  });

  try {
    await open(app);
    const input = page.getByTestId("find-input");
    const count = page.getByTestId("find-count");
    const toolCard = page.getByTestId("tool-card");
    await page.keyboard.press("Meta+f");
    await input.fill("needle");
    await expect(count).toHaveText("1 of 2");
    await expect(toolCard.getByTestId("output")).toBeVisible();
    await waitFrames(page, 3);
    await toolCard.locator("button[aria-expanded]").evaluate((button) => (button as HTMLButtonElement).click());
    await expect(toolCard.getByTestId("output")).toHaveCount(0);

    await page.evaluate((id) => {
      window.addEventListener("swarm:find-output", (event) => {
        const { preview, line } = (event as CustomEvent<{ preview: string; line: number }>).detail;
        if (preview === id) document.documentElement.dataset.findStepLine = String(line);
      });
    }, preview);
    hold = true;
    await streamFrame(page, "rows", {
      key: `${process.env.SWARM_E2E_LIVE!}:chair`, upsert: rows([row("a41", "Another needle")], 0, {}, { a41: [{ f: "text" }] }).rows, end_offset: 501,
    });
    await requested;

    const now = await page.evaluate(() => Date.now());
    await page.clock.pauseAt(new Date(now + 100));
    await input.press("Enter");
    await expect(toolCard.getByTestId("output")).toHaveCount(1, { timeout: 2_000 });
    release();
    await expect(count).toHaveText("3 of 3");
    await page.clock.runFor(100);
    await page.clock.resume();

    await expect(toolCard.getByTestId("output")).toBeVisible();
    await expect(page.locator("html")).toHaveAttribute("data-find-step-line", String(target), { timeout: 2_000 });
    const distance = () => page.getByTestId("transcript").evaluate((el) => {
      const match = CSS.highlights.get("find-current")?.values().next().value as Range | undefined;
      const rect = match?.getBoundingClientRect();
      const view = el.getBoundingClientRect();
      return rect ? Math.abs(rect.top + rect.height / 2 - view.top - view.height / 2) : Infinity;
    });
    await expect.poll(distance).toBeLessThan(24);
  } finally {
    release();
    await page.clock.resume();
    await page.unrouteAll({ behavior: "ignoreErrors" });
  }
});

test("an opened saved thought reveals the cut lines on request", async ({ page, app }) => {
  await mockRows(page, [row("t1", lines("The saved thought ends here"), "thought")]);
  await open(app);
  const thought = page.getByTestId("row").filter({ has: page.getByRole("button", { name: "Thinking", exact: true }) });
  await thought.getByRole("button", { name: "Thinking", exact: true }).click();
  await expect(thought.getByTestId("thought-text")).toContainText("Check result 12");
  await expect(thought).toContainText("+4 lines");
  await expect(thought.getByText("The saved thought ends here")).not.toBeVisible();
  const x = await thought.evaluate((el) => [
    el.querySelector(".disclosure span"), el.querySelector("[data-testid=thought-text]"), el.querySelector(".cut-line span"),
  ].map((part) => part!.getBoundingClientRect().x));
  expect(x[1]).toBeCloseTo(x[0], 1);
  expect(x[2]).toBeCloseTo(x[0], 1);
  await captureThemes(page, thought, "thought-cut");
  await thought.getByRole("button", { name: "Show all", exact: true }).click();
  await expect(thought.getByTestId("thought-text")).toContainText("The saved thought ends here");
});

test("Find reveals a cut user message and highlights a match beyond the cut", async ({ page, app }) => {
  const last = "Please check the socket timeout";
  const start = "Keep the worker response with the rest of this long review request";
  const messageText = lines(last).replace("Check result 1\n", `${start}\n`);
  const children: Inline[] = messageText.split("\n").flatMap((value, i): Inline[] =>
    i === 0 ? [{ type: "strong", value: [{ type: "text", value }] }] : [{ type: "break" }, { type: "text", value }]);
  const result = rows([row("u1", messageText, "user")], 0, {}, { u1: [{ f: "text" }] });
  paint(result.rows[0], { blocks: [{ type: "paragraph", value: children }] });
  await page.route("**/api/rows?*", (route) => route.fulfill({ json: result }));
  await open(app);
  const message = page.locator('[data-id="u1"]');
  await expect(message.getByRole("button", { name: "Show all", exact: true })).toBeVisible();
  await expect(message).toContainText("+4 lines");
  await expect(message.locator("strong")).toHaveText(start);
  await expect(message).not.toContainText(last);

  const wide = page.viewportSize()!;
  await page.setViewportSize({ width: 390, height: wide.height });
  await expect.poll(() => message.locator("strong").evaluate((el) => el.getClientRects().length)).toBeGreaterThan(1);
  await expect(message).toContainText("+4 lines");
  await page.setViewportSize(wide);
  await captureThemes(page, message, "user-cut");

  await page.keyboard.press("Meta+f");
  await page.getByTestId("find-input").fill("socket timeout");
  const count = page.getByTestId("find-count").and(page.getByRole("status"));
  await expect(count).toHaveText("1 of 1", { timeout: 2_000 });
  await expect.poll(() => page.evaluate(() => String(CSS.highlights.get("find-current")?.values().next().value))).toBe("socket timeout");
  await expect(message).toContainText(last);
});

test("a cut user message counts all the lines of an omitted code block", async ({ page, app }) => {
  const paragraphs: Block[] = Array.from({ length: 12 }, (_, i) => ({
    type: "paragraph", value: [{ type: "text", value: `Paragraph ${i + 1}` }],
  }));
  const text = Array.from({ length: 300 }, (_, i) => `const check${i + 1} = true;`).join("\n");
  const result = rows([row("u1", "A user message with a code block", "user")]);
  paint(result.rows[0], { blocks: [...paragraphs, { type: "code", value: { label: "ts", text } }] });
  await page.route("**/api/rows?*", (route) => route.fulfill({ json: result }));

  await open(app);
  const message = page.locator('[data-id="u1"]');
  await expect(message).toContainText("+300 lines");
  await expect(message.locator(".md-code")).toHaveCount(0);
  await message.getByRole("button", { name: "Show all", exact: true }).click();
  await expect(message.locator(".md-code pre")).toContainText("const check300 = true;");
});

test("live thinking shows its last four lines without growing a box", async ({ page, app }) => {
  await mockRows(page, [row("live-thought", lines("The current thought"), "thought")]);
  await open(app);
  const thought = page.getByTestId("thought-text");
  await expect(thought).toHaveText("Check result 13\nCheck result 14\nCheck result 15\nThe current thought", { useInnerText: true });
  const shape = await thought.evaluate((el) => {
    const s = getComputedStyle(el);
    return [el.clientHeight / parseFloat(s.lineHeight), s.borderTopWidth];
  });
  expect(shape[0]).toBeCloseTo(4, 1);
  expect(shape[1]).toBe("0px");
  await captureThemes(page, page.locator('[data-id="live-thought"]'), "thought-live");
});

test("long code reports its size and scrolls to the last line", async ({ page, app }) => {
  const code = Array.from({ length: 41 }, (_, i) => `const check${i + 1} = true;`).join("\n");
  await mockRows(page, [row("a1", `\`\`\`ts\n${code}\n\`\`\``)]);
  await open(app);
  const card = page.locator(".md-code");
  const box = card.locator("pre");
  await expect(card.locator(".md-head")).toContainText("41 lines");
  expect(await box.evaluate((el) => el.clientHeight)).toBeLessThanOrEqual(360);
  await captureThemes(page, card, "code-window");
  await box.evaluate((el) => { el.scrollTop = el.scrollHeight; });
  expect(await box.evaluate((el) => el.scrollTop)).toBeGreaterThan(0);
  await expect(box.getByText("check41", { exact: true })).toBeInViewport();
});

test("long reply code keeps the reply font size and thought fences stay plain text", async ({ page, app }) => {
  const snippet = Array.from({ length: 41 }, (_, i) => `const item${i + 1} = true;`).join("\n");
  const fence = `\`\`\`ts\n${snippet}\n\`\`\``;
  const thought = "```ts\nconst thought = true;\n```";
  await mockRows(page, [row("t1", thought, "thought"), row("a1", fence)]);
  await open(app);

  await expect(page.locator('[data-id="a1"] pre.scroll-window code')).toHaveCSS("font-size", "12.25px");
  await page.getByRole("button", { name: "Thinking", exact: true }).click();
  const saved = page.getByTestId("thought-text");
  await expect(saved).toHaveText(thought);
  await expect(saved).toHaveCSS("font-size", "13px");
});

test("a failed turn presents the original CLI text as one non-interactive row", async ({ page, app }) => {
  const source = "API Error: 529 Overloaded";
  await mockRows(page, [row("e1", source, "error")]);
  await open(app);
  const error = page.locator('[data-id="e1"]');
  await expect(error.getByText(source, { exact: true })).toBeVisible();
  await expect(error.getByText(source, { exact: true })).toHaveCSS("font-family", /JetBrains Mono/);
  await expect(error.getByText("Error", { exact: true })).toBeVisible();
  await expect(error.getByRole("button")).toHaveCount(0);
  await captureThemes(page, error, "cli-error");
});
