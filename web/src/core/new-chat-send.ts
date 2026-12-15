import { SendUnconfirmed } from "./api";
import type { App } from "./app";
import { message } from "./app-types";

/** The owner can start typing in the live chat before the starting draft arrives. */
export function carryDraft(app: App, session: string, draft: string, held: string[]) {
  if (!draft && !held.length) return;
  const live = app.composing.draft(session);
  const kept = [...held, live ? draft.trimEnd() : draft, live].filter(Boolean).join("\n\n");
  app.composing.replaceDraft(session, kept);
}

function stopQueue(app: App, session: string, remaining: string[], fallbackDraft: string, err: unknown) {
  if (err instanceof SendUnconfirmed) {
    // Do not put a possibly delivered prompt back in front of the next message.
    carryDraft(app, session, "", remaining.slice(1));
    return app.notice(err.message, true);
  }
  const live = app.composing.draft(session) || fallbackDraft;
  app.composing.replaceDraft(session, [...remaining, live].filter(Boolean).join("\n\n"));
  app.notice(`Your next message did not send: ${message(err)}. It is in the chat's text box.`, true);
}

export async function sendQueued(app: App, session: string, queued: string[], fallbackDraft: string, confirmed: boolean) {
  for (const [i, text] of queued.entries()) {
    try {
      // A failed refresh leaves the previous chair in memory.
      if (!confirmed || app.draft.error) throw new Error("Swarm could not check the agent's input");
      const { disabled } = app.composing.chair(session);
      if (disabled) throw new Error(disabled);
      await app.api.action("/api/chat/send", { session, agent: "chair", text });
    } catch (err) {
      return stopQueue(app, session, queued.slice(i), fallbackDraft, err);
    }
  }
}
