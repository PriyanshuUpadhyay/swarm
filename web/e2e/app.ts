import { test as base, type ConsoleMessage, type Page } from "@playwright/test";

export { expect } from "@playwright/test";

type ErrorOptions = {
  console?: true | ((message: ConsoleMessage) => boolean);
  cancelledFetch?: true;
};

export type App = {
  page: Page;
  open(path?: string): Promise<void>;
  ready(): Promise<void>;
  errors(options?: ErrorOptions): string[];
};

export const test = base.extend<{ app: App }>({
  app: async ({ page }, use) => {
    const ready = async () => { await page.waitForFunction(() => window.__swarmReady === true); };
    await use({
      page,
      ready,
      async open(path = "/") {
        const served = process.env.SWARM_SERVE_URL;
        if (!served) throw new Error("Missing SWARM_SERVE_URL from the Playwright server fixture");
        const url = new URL(served);
        await page.goto(`${url.origin}${path}${url.hash}`);
        await ready();
      },
      errors({ console, cancelledFetch } = {}) {
        const errors: string[] = [];
        page.on("pageerror", ({ message }) => {
          // WebKit reports layout-only observer loops and, on reload, cancelled fetches.
          if (message.startsWith("ResizeObserver loop") || (cancelledFetch && message.endsWith("due to access control checks."))) return;
          errors.push(message);
        });
        if (console) page.on("console", (message) => {
          if (message.type() === "error" && (console === true || !console(message))) errors.push(message.text());
        });
        return errors;
      },
    });
  },
});
