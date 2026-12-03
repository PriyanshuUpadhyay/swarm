import type { Page } from "@playwright/test";
import { cpSync, mkdirSync } from "node:fs";
import { join, resolve } from "node:path";

export const SHOTS = resolve(import.meta.dirname, "../../tmp/shots");

export function makeShotFolder() {
  if (process.env.E2E_SHOTS) mkdirSync(SHOTS, { recursive: true });
}

export const fixtures = resolve(import.meta.dirname, "../../paperclip-flow/tests/fixtures/state");
export async function setupFlow(page: Page, paused = false) {
  const url = new URL(process.env.SWARM_SERVE_URL!);
  const state = join(process.env.SWARM_E2E_HOME!, ".swarm", "flow");
  cpSync(fixtures, state, { recursive: true });
  if (paused) {
    const start = new Date("2026-12-02T12:00:00Z");
    await page.clock.install({ time: start });
    await page.clock.pauseAt(new Date(start.getTime() + 1_000));
  } else await page.clock.install();
  return { url, state };
}
