// Shared test fixtures for Swarm-native Flow core unit tests.

import type { Agent, Snapshot } from "./api";
import { chair, session } from "./chat-fixtures";
import type { FlowEvent, FlowItem, FlowSnapshot } from "./flow";

export const FLOW_TEST_NOW = 1_700_000_500;

export function makeFlowItem(
  overrides: Partial<FlowItem> & Pick<FlowItem, "item_key" | "source" | "status">,
): FlowItem {
  return {
    delivery_pending: overrides.status === "open" || overrides.status === "waiting",
    holding_worker_ids: [],
    title: overrides.item_key,
    swarm_session_id: null,
    swarm_workspace: null,
    swarm_role: "chat",
    source_url: null,
    draft_pr_url: null,
    created_unix_secs: FLOW_TEST_NOW - 100,
    replied_unix_secs: null,
    ...overrides,
  };
}

export function makeFlowEvent(
  overrides: Partial<FlowEvent> & Pick<FlowEvent, "event_key" | "source" | "received_unix_secs" | "disposition">,
): FlowEvent {
  const itemKey = overrides.item_key ?? null;
  return {
    item_key: itemKey,
    trigger_key: overrides.trigger_key ?? itemKey,
    title: null,
    ...overrides,
  };
}

export function makeFlowSnapshot(overrides: Partial<FlowSnapshot> = {}): FlowSnapshot {
  return {
    version: 2,
    now_unix_secs: FLOW_TEST_NOW,
    configured: true,
    paused: false,
    lead_session_id: "lead-sess-1",
    waiting_total: 0,
    items_total: overrides.items?.length ?? 0,
    pending_total: overrides.pending_events?.length ?? 0,
    sent_total: overrides.sent_events?.length ?? 0,
    sent_stale_total: 0,
    sent_capped: false,
    events_total: overrides.events?.length ?? 0,
    events_capped: false,
    config: { repo: "acme/demo", base_branch: "develop" },
    bridge: { running: true, listen_url: "http://127.0.0.1:39015" },
    items: [],
    pending_events: [],
    sent_events: [],
    events: [],
    ...overrides,
  };
}

export function makeSwarmSnapshot(
  sessionId = "sess-2527",
  workers: Agent[] = [],
  chairState: Agent["state"] = "working",
): Snapshot {
  const cwd = "/tmp/work/demo/wt/feat-artifact-pics";

  return {
    version: 1,
    sessions: [
      session({ id: sessionId, cwd, workspace: cwd, created_at: FLOW_TEST_NOW - 400, adapter: "pty", project: "demo" }),
    ],
    agents: {
      [sessionId]: [chair({ role: "chat", state: chairState, pane: "pty:0" }), ...workers],
    },
  };
}

export function rowByKey<T extends { itemKey: string }>(rows: readonly T[], itemKey: string): T {
  const found = rows.find((r) => r.itemKey === itemKey);
  if (!found) throw new Error(`missing row for ${itemKey}`);
  return found;
}
