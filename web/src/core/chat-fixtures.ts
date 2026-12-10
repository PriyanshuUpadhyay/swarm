// Shared chat, chair, and open-chat fixtures for core tests.

import type { Agent, Session } from "./api";
import type { App } from "./app";
import type { Chat } from "./app-types";

const CHAT_ID = "chat";

export const session = (extra: Partial<Session> = {}): Session => ({
  id: CHAT_ID,
  cwd: "/work/app",
  created_at: 0,
  chair_provider: "claude",
  adapter: "tmux-swarm",
  project: null,
  workspace: "/work/app",
  ...extra,
});
export const chair = (extra: Partial<Agent> = {}): Agent => ({ id: "orchestrator", role: "orchestrator", state: null, alive: true, pane: "%1", ...extra });

/** Opens a chat directly on `app` for transcript tests (ready by default, skipping navigation). */
export function openChat(app: App, extra: Partial<Chat> = {}): Chat {
  app.draft.openId = CHAT_ID;
  const chat = app.reading.newChat(CHAT_ID);
  Object.assign(chat, { state: "ready", older: 10 }, extra);
  return chat;
}
