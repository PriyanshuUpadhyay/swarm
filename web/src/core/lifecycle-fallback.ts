import type { App } from "./app";

export function followFallback(app: App, old: string, next: unknown, fallback: string) {
  app.notice(fallback, !next);
  if (typeof next === "string" && next !== old && app.draft.openId === old) {
    void app.navigation.refreshSnapshot().then(() => {
      if (app.draft.openId === old) app.navigation.openChat(next, undefined, { keepSurface: true });
    }).catch((err: unknown) => app.notice(String(err), true));
  }
}
