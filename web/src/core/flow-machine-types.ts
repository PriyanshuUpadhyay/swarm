// Shared types and selectors for the Flow 5-stage state machine (1B/2A/3A/4A and 5A/6A).

import type { Agent, Snapshot } from "./api";
import type { FlowEvent } from "./flow";
import type { Status } from "./nav";
import { isChair, midTurn, paneStatus, type PaneStatus } from "./panes";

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
  status: PaneStatus;
  alive: boolean;
  holdsDelivery: boolean;
};

export type PendingMachineRow = {
  id: string;
  kind: "pending" | "sent";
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
  eventsLoaded: number;
};

const LEAD_SKIP_KEY_PREFIX = "lead_skip:";
const LEAD_NOTIFY_KEY_PREFIX = "lead_notify_dm:";
const LEAD_FOLLOWUP_KEY_PREFIX = "lead_followup:";

const WORKER_SORT_ORDER: Record<PaneStatus, number> = {
  error: 0,
  blocked: 1,
  working: 2,
  done: 3,
  ended: 4,
};

function stripNumericSuffix(text: string, sep: string): string | null {
  const idx = text.lastIndexOf(sep);
  if (idx <= 0) return null;
  const tail = text.slice(idx + 1);
  return /^\d+$/.test(tail) ? text.slice(0, idx) : null;
}

export function itemKeyOfEvent(event: FlowEvent): string | null {
  if (event.item_key && event.item_key.trim()) return event.item_key;

  if (event.event_key.startsWith(LEAD_SKIP_KEY_PREFIX)) {
    const rest = event.event_key.slice(LEAD_SKIP_KEY_PREFIX.length);
    const parsed = (stripNumericSuffix(rest, "@") ?? rest).trim();
    return parsed || null;
  }

  if (event.event_key.startsWith(LEAD_NOTIFY_KEY_PREFIX)) {
    const rest = event.event_key.slice(LEAD_NOTIFY_KEY_PREFIX.length);
    const parsed = (stripNumericSuffix(rest, ":") ?? rest).trim();
    return parsed || null;
  }

  if (event.event_key.startsWith(LEAD_FOLLOWUP_KEY_PREFIX)) {
    const rest = event.event_key.slice(LEAD_FOLLOWUP_KEY_PREFIX.length);
    const withoutNs = stripNumericSuffix(rest, ":") ?? rest;
    const sessSep = withoutNs.lastIndexOf(":");
    const parsed = (sessSep > 0 ? withoutNs.slice(0, sessSep) : withoutNs).trim();
    return parsed || null;
  }

  return null;
}

export function workersForSession(
  sessionId: string | null,
  swarmSnapshot: Snapshot | null,
): FlowWorkerSummary[] {
  if (!sessionId || !swarmSnapshot) return [];

  const session = swarmSnapshot.sessions.find((s) => s.id === sessionId);
  const agents: Agent[] = swarmSnapshot.agents[sessionId] ?? [];
  const workers: FlowWorkerSummary[] = [];

  for (const agent of agents) {
    if (session ? isChair(agent, session) : agent.id === "orchestrator") continue;

    // Derive live state from paneStatus, while preserving terminal error markers after exit.
    const liveStatus = paneStatus(agent);
    const status: PaneStatus = agent.state === "error" ? "error" : liveStatus;
    const alive = liveStatus !== "ended";

    workers.push({
      id: agent.id,
      role: agent.role || "worker",
      status,
      alive,
      holdsDelivery: alive && midTurn(liveStatus),
    });
  }

  workers.sort((a, b) => WORKER_SORT_ORDER[a.status] - WORKER_SORT_ORDER[b.status] || a.id.localeCompare(b.id));
  return workers;
}

export function filterDecisionRows(
  rows: readonly DecisionMachineRow[],
  filter: DecisionFilter,
  hideSkipped: boolean,
): DecisionMachineRow[] {
  return rows.filter((r) => {
    if (hideSkipped && r.isSkipped) return false;
    switch (filter) {
      case "active": return r.isActive;
      case "needs_input": return r.isWaiting;
      case "failed": return r.isFailed;
      case "all": return true;
    }
  });
}
