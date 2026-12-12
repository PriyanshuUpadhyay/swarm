// Shared types and selectors for the Flow 5-stage state machine (1B/2A/3A/4A and 5A/6A).

import type { Agent, Snapshot } from "./api";
import { SKIP_PREFIX, type FlowEvent } from "./flow";
import type { Status } from "./nav";
import { isChair, paneStatus, type PaneStatus } from "./panes";

export const FLOW_STAGES = ["Event", "Lead", "Decision", "Chat", "Deliver"] as const;
export type StageName = (typeof FLOW_STAGES)[number];
export type StageStep = 1 | 2 | 3 | 4 | 5;
export type StageState = "done" | "working" | "waiting" | "failed" | "ended" | "bypass" | "todo";
export type StageTrack = [StageState, StageState, StageState, StageState, StageState];

export const LEAD_BRANCHES = ["spawn", "followup", "notify-dm", "skip"] as const;
export type LeadBranch = (typeof LEAD_BRANCHES)[number];

export type StageNodeInfo = {
  step: StageStep;
  name: StageName;
  state: StageState;
  headline: string;
  detail: string;
  connectorLabel?: string;
  branches?: readonly string[];
};

export function stageNode(
  step: StageStep,
  state: StageState,
  headline: string,
  detail: string,
  extra?: Pick<StageNodeInfo, "connectorLabel" | "branches">,
): StageNodeInfo {
  return { step, name: FLOW_STAGES[step - 1], state, headline, detail, ...extra };
}

export function stageHeading(step: StageStep, label: string = FLOW_STAGES[step - 1]): string {
  return `${step}. ${label}`;
}

export function trackFromStages(stages: readonly StageNodeInfo[]): StageTrack {
  return [stages[0].state, stages[1].state, stages[2].state, stages[3].state, stages[4].state];
}

export function isChatDecisionDisposition(disposition: string): boolean {
  return disposition === "lead_spawned"
    || disposition === "lead_followup"
    || disposition === "review_chat_starting";
}

export function isLeadDecisionDisposition(disposition: string): boolean {
  return isChatDecisionDisposition(disposition)
    || disposition === "lead_notified_dm"
    || disposition.startsWith(SKIP_PREFIX);
}

export type FlowWorkerSummary = {
  id: string;
  role: string;
  status: PaneStatus;
  alive: boolean;
  holdsDelivery: boolean;
};

export type PendingMachineRow = {
  id: string;
  eventKey: string;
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
  leadDecisionUnixSecs: number;
  track: StageTrack;
  stages: StageNodeInfo[];
  sessionId: string | null;
  workspace: string | null;
  sourceUrl: string | null;
  draftPrUrl: string | null;
  linkedEvents: FlowEvent[];
  linkedTriggerKeys: string[];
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
};

export type FlowMachineModel = {
  pendingRows: PendingMachineRow[];
  preLeadExits: PreLeadExitRow[];
  decisionRows: DecisionMachineRow[];
  counts: DecisionCounts;
  pendingCount: number;
  sentCount: number;
  itemsTotal: number;
  eventsLoaded: number;
  eventsTotal: number;
};

// Flow intentionally ranks blocked workers ahead of working workers (unlike background.ts GROUP_ORDER)
// so human-input blockers surface immediately after failed panes.
const WORKER_SORT_ORDER: Record<PaneStatus, number> = {
  error: 0,
  blocked: 1,
  working: 2,
  done: 3,
  ended: 4,
};

export function itemKeyOfEvent(event: FlowEvent): string | null {
  return event.item_key || null;
}

// Mirrors flow_delivery.py: live child panes with null, working, or blocked state hold delivery.
function agentHoldsDelivery(agent: Agent): boolean {
  return agent.alive === true && (agent.state == null || agent.state === "working" || agent.state === "blocked");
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

    // Derive display status from paneStatus while keeping terminal error markers and exact bridge hold rules.
    const liveStatus = paneStatus(agent);
    const status: PaneStatus = agent.state === "error" ? "error" : liveStatus;
    const alive = liveStatus !== "ended";

    workers.push({
      id: agent.id,
      role: agent.role || "worker",
      status,
      alive,
      holdsDelivery: agentHoldsDelivery(agent),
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
