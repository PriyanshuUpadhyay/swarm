import { expect, test } from "@playwright/test";

test("a 1 px line parts each sidebar group from the one above it", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  const url = new URL(process.env.SWARM_SERVE_URL!);
  await page.goto(`${url.origin}/${url.hash}`);
  await page.waitForFunction(() => window.__swarmReady === true);

  const headers = page.getByTestId("sidebar").locator('[data-testid="tree-row"].head');
  const first = headers.first();
  const second = headers.nth(1);
  await expect(first).toBeVisible();
  await expect(second).toBeVisible();
  expect(await first.evaluate((el) => getComputedStyle(el, "::after").content)).toBe("none");

  const line = await second.evaluate((el) => {
    const { content, position, top, height, backgroundColor } = getComputedStyle(el, "::after");
    const headerTop = el.getBoundingClientRect().top;
    const lineTop = headerTop + el.clientTop + parseFloat(top);
    const previousBottom = el.previousElementSibling!.getBoundingClientRect().bottom;

    // Resolve the token in the same color format as the computed pseudo-element style.
    const root = document.documentElement;
    const swatch = document.createElement("span");
    swatch.style.color = getComputedStyle(root).getPropertyValue("--border").trim();
    document.body.append(swatch);
    const borderColor = getComputedStyle(swatch).color;
    swatch.remove();
    return { content, position, height, backgroundColor, borderColor, lineTop, previousBottom, headerTop };
  });

  expect(line).toMatchObject({ content: '""', position: "absolute", height: "1px", backgroundColor: line.borderColor });
  expect(line.lineTop).toBeGreaterThan(line.previousBottom);
  expect(line.lineTop + parseFloat(line.height)).toBeLessThan(line.headerTop);
});
