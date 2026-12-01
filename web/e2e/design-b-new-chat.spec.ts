import { expect, test } from "@playwright/test";
import { open } from "./settings-helpers";
import { captureThemes } from "./ux-helpers";

test("the 680 px new-chat composer uses the display face only for its question", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await open(page);
  await page.getByTestId("home-button").click();

  const composer = page.getByTestId("new-chat-composer");
  const heading = composer.getByRole("heading", { name: "What should we work on?" });
  await expect(composer).toHaveCSS("width", "680px");
  await expect(heading).toHaveCSS("font-family", /Instrument Serif/);
  await expect(heading).toHaveCSS("font-size", "44px");
  await expect(heading).toHaveCSS("line-height", "52px");

  const prompt = composer.getByTestId("new-chat-prompt");
  await expect(prompt).not.toHaveCSS("font-family", /Instrument Serif/);

  // The chips and Start chat are one 32 px row; the key hints sit under the card, not beside the button.
  const boxes = await Promise.all(
    ["chip-project", "chip-place", "chip-run", "new-chat-start"].map((id) => composer.getByTestId(id).boundingBox()),
  );
  for (const box of boxes) expect({ y: box?.y, height: box?.height }).toEqual({ y: boxes[0]?.y, height: 32 });
  const keys = await composer.getByTestId("new-chat-keys").boundingBox();
  expect(keys?.y).toBeGreaterThan((boxes[3]?.y ?? 0) + (boxes[3]?.height ?? 0));

  await captureThemes(page, composer, "new-chat");
  await prompt.fill("Review the failing check.");
  await expect(composer.getByTestId("new-chat-start")).toBeEnabled();
});
