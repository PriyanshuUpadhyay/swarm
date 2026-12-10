// A chat and its chair, for the composer and run chip tests.

import type { Agent, Session } from "./api";
import type { App } from "./app";
import type { Chat } from "./app-types";

export const session = (extra: Partial<Session> = {}): Session => ({
  id: "chat",
  cwd: "/work/app",
  created_at: 0,
  chair_provider: "claude",
  adapter: "tmux-swarm",
  project: null,
  workspace: "/work/app",
  ...extra,
});
export const chair = (extra: Partial<Agent> = {}): Agent => ({ id: "orchestrator", role: "orchestrator", state: null, alive: true, pane: "%1", ...extra });

/** Opens a ready chat on `app` for transcript tests. */
export function openChat(app: App, extra: Partial<Chat> = {}): Chat {
  app.draft.openId = "chat";
  const chat = app.reading.newChat("chat");
  Object.assign(chat, { state: "ready", older: 10 }, extra);
  return chat;
}
