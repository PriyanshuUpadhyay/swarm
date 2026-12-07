import { createStore } from "./store";

// The open subagent chat: a subagent's own log, read-only (ADR 0140).
/** Joins the parent agent and the call id; the server's `subagent::MARK` splits it. */
export const subagentAgent = (agent: string, callId: string) => `${agent}~sub~${callId}`;

export type OpenSubagent = { chatId: string; callId: string; title: string; sourceSession?: string };

const store = createStore<OpenSubagent | null>(null);
export const openSubagent = store.set;
export const closeSubagent = () => store.set(null);
export const currentSubagent = () => store.state;
export const subscribeSubagent = store.subscribe;
