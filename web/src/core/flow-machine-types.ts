// Shared types and selectors for the Flow 5-stage state machine (1B/2A/3A/4A and 5A/6A).

import type { Agent, Snapshot } from "./api";
import {
  pendingCount,
  queueBoxProps,
  type FlowEvent,
  type FlowItem,
  type FlowSnapshot,
  type StatusBoxSummary,
} from "./flow";
import type { Status } from "./nav";

export const FLOW_STAGES = ["Event", "Lead", "Decision", "Chat", "Deliver"] as const;
export type StageName = (typeof FLOW_STAGES)[number];
export type StageState = "done" | "working" | "waiting" | "failed" | "ended" | "bypass" | "todo";
export type StageTrack = [StageState, StageState, StageState, StageState, StageState];

export type StageNodeInfo = {
  step: 1 | 2 | 3 | 4 | 5;
  name: StageName;
  state: StageState;
  headline: string;
  detail: string;
  connectorLabel?: string;
  branches?: readonly string[];
};

export type FlowWorkerSummary = {
  id: string;
  role: string;
  state: string;
  alive: boolean;
  rank: number;
  holdsDelivery: boolean;
};

export type PendingMachineRow = {
  id: string;
  kind: "pending" | "sent";
  eventKey: string;
  itemKey: string;
  source: string;
  title: string;
  badge: string;
  glyphStatus: Status;
  detail: string;
  timestampUnixSecs: number;
  track: StageTrack;
  stages: StageNodeInfo[];
  linkedEvents: FlowEvent[];
};

export type PreLeadExitRow = {
  id: string;
  eventKey: string;
  itemKey: string | null;
  source: string;
  title: string;
  badge: string;
  glyphStatus: Status;
  detail: string;
  timestampUnixSecs: number;
  track: StageTrack;
};

export type DecisionRowKind = "chat" | "notify_dm" | "lead_skip";
export type DecisionFilter = "all" | "active" | "needs_input" | "failed";

export type DecisionMachineRow = {
  id: string;
  kind: DecisionRowKind;
  itemKey: string;
  source: string;
  title: string;
  badge: string;
  badgeTone: "neutral" | "waiting" | "done" | "failed" | "skip";
  glyphStatus: Status | "idle";
  detail: string;
  timestampUnixSecs: number;
  track: StageTrack;
  stages: StageNodeInfo[];
  sessionId: string | null;
  workspace: string | null;
  sourceUrl: string | null;
  draftPrUrl: string | null;
  item: FlowItem | null;
  linkedEvents: FlowEvent[];
  eventCount: number;
  workers: FlowWorkerSummary[];
  holdingWorkers: FlowWorkerSummary[];
  isActive: boolean;
  isWaiting: boolean;
  isFailed: boolean;
  isSkipped: boolean;
};

export type DecisionCounts = {
  all: number;
  active: number;
  needsInput: number;
  failed: number;
  skipped: number;
};

export type FlowMachineModel = {
  pendingRows: PendingMachineRow[];
  preLeadExits: PreLeadExitRow[];
  decisionRows: DecisionMachineRow[];
  counts: DecisionCounts;
  pendingCount: number;
  sentCount: number;
};

const LEAD_SKIP_KEY_PREFIX = "lead_skip:";
const LEAD_NOTIFY_KEY_PREFIX = "lead_notify_dm:";

export function itemKeyOfEvent(event: FlowEvent): string | null {
  if (event.item_key && event.item_key.trim()) return event.item_key;
  if (event.event_key.startsWith(LEAD_SKIP_KEY_PREFIX)) {
    const parsed = event.event_key.slice(LEAD_SKIP_KEY_PREFIX.length).trim();
    return parsed || null;
  }
  if (event.event_key.startsWith(LEAD_NOTIFY_KEY_PREFIX)) {
    const rest = event.event_key.slice(LEAD_NOTIFY_KEY_PREFIX.length);
    const lastColon = rest.lastIndexOf(":");
    const parsed = (lastColon > 0 ? rest.slice(0, lastColon) : rest).trim();
    return parsed || null;
  }
  return null;
}

function workerRank(state: string, alive: boolean): number {
  const s = state.toLowerCase();
  if (s === "error" || s === "failed") return 0;
  if (s === "blocked" || s === "waiting") return 1;
  if (alive && (s === "working" || s === "")) return 2;
  if (s === "done") return 3;
  return 4;
}

export function workersForSession(
  sessionId: string | null,
  swarmSnapshot: Snapshot | null,
): FlowWorkerSummary[] {
  if (!sessionId || !swarmSnapshot) return [];
  const agents: Agent[] = swarmSnapshot.agents[sessionId] ?? [];
  const workers: FlowWorkerSummary[] = [];
  for (const agent of agents) {
    if (agent.id === "orchestrator") continue;
    const state = (agent.state ?? "").toLowerCase();
    const alive = Boolean(agent.alive);
    const holdsDelivery = alive && (!state || state === "working" || state === "blocked");
    workers.push({
      id: agent.id,
      role: agent.role || "worker",
      state: state || (alive ? "working" : "ended"),
      alive,
      rank: workerRank(state, alive),
      holdsDelivery,
    });
  }
  workers.sort((a, b) => a.rank - b.rank || a.id.localeCompare(b.id));
  return workers;
}

export function filterDecisionRows(
  rows: readonly DecisionMachineRow[],
  filter: DecisionFilter,
  hideSkipped: boolean,
): DecisionMachineRow[] {
  return rows.filter((r) => {
    if (hideSkipped && r.isSkipped) return false;
    if (filter === "active") return r.isActive;
    if (filter === "needs_input") return r.isWaiting;
    if (filter === "failed") return r.isFailed;
    return true;
  });
}

export function queueSummaryBox(snapshot: FlowSnapshot): StatusBoxSummary {
  const pend = pendingCount(snapshot);
  const sent = (snapshot.sent_events ?? []).length;
  if (pend > 0 && sent > 0) {
    return {
      status: "blocked",
      tone: "waiting",
      value: `${pend} pending · ${sent} sent`,
      detail: snapshot.paused ? "Queue held while Flow is paused" : `${pend} queued · ${sent} awaiting Lead`,
    };
  }
  if (pend === 0 && sent > 0) {
    return {
      status: "working",
      tone: "neutral",
      value: `${sent} sent to Lead`,
      detail: "Awaiting Lead decision",
    };
  }
  return queueBoxProps(snapshot);
}
