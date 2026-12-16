// Shared types and selectors for the Flow 4-stage state machine (Event -> Rules -> Chat -> Deliver).

import type { Snapshot } from "./api";
import type { FlowEvent, FlowPendingEvent } from "./flow";
import type { Status } from "./nav";
import { agentsOf, isChair, paneStatus, type PaneStatus } from "./panes";

export const FLOW_STAGES = ["Event", "Rules", "Chat", "Deliver"] as const;
type StageName = (typeof FLOW_STAGES)[number];
type StageStep = 1 | 2 | 3 | 4;
export type StageState = "done" | "working" | "waiting" | "failed" | "ended" | "bypass" | "todo";
export type StageTrack = [StageState, StageState, StageState, StageState];

export type ChatDecisionMeta = {
  ruleLabel: string;
  ruleDetail: string;
  ruleConn: string;
};

// Single source of truth for chat-creating rule dispositions (plus legacy Lead rows) and their stage copy/connectors.
export const CHAT_DECISION_META: Record<string, ChatDecisionMeta> = {
  rule_spawned: { ruleLabel: "Spawn worktree chat", ruleDetail: "Deterministic rule", ruleConn: "spawn" },
  rule_followup: { ruleLabel: "Follow up existing chat", ruleDetail: "Matched open chat", ruleConn: "follow" },
  lead_spawned: { ruleLabel: "Spawn worktree chat", ruleDetail: "Legacy routing decision", ruleConn: "spawn" },
  lead_followup: { ruleLabel: "Follow up existing chat", ruleDetail: "Legacy routing decision", ruleConn: "follow" },
  review_chat_starting: { ruleLabel: "Review started", ruleDetail: "Started PR review", ruleConn: "spawn" },
};

export type StageNodeInfo = {
  step: StageStep;
  name: StageName;
  state: StageState;
  headline: string;
  detail: string;
  connectorLabel?: string;
};

export function stageNode(
  step: StageStep,
  state: StageState,
  headline: string,
  detail: string,
  extra?: Pick<StageNodeInfo, "connectorLabel">,
): StageNodeInfo {
  return { step, name: FLOW_STAGES[step - 1], state, headline, detail, ...extra };
}

export function stageHeading(step: StageStep, label: string = FLOW_STAGES[step - 1]): string {
  return `${step}. ${label}`;
}

export function trackFromStages(stages: readonly StageNodeInfo[]): StageTrack {
  return [stages[0].state, stages[1].state, stages[2].state, stages[3].state];
}

export function isChatDecisionDisposition(disposition: string): boolean {
  return Object.hasOwn(CHAT_DECISION_META, disposition);
}

export type FlowWorkerSummary = {
  id: string;
  role: string;
  status: PaneStatus;
  alive: boolean;
  holdsDelivery: boolean;
};

type MachineRowBase<G extends string = Status> = {
  id: string;
  source: string;
  title: string;
  badge: string;
  glyphStatus: G;
  detail: string;
  timestampUnixSecs: number;
  track: StageTrack;
};

export type PendingMachineRow = MachineRowBase & {
  eventKey: string;
  status: FlowPendingEvent["status"];
  canDismiss: boolean;
  itemKey: string;
  stages: StageNodeInfo[];
  linkedEvents: FlowEvent[];
};

export type PreRuleExitRow = MachineRowBase & {
  eventKey: string;
  canResend: boolean;
};

export const DECISION_FILTERS = [
  { id: "all", label: "All", countKey: "all" },
  { id: "active", label: "Active", countKey: "active" },
  { id: "needs_input", label: "Needs input", countKey: "needsInput" },
  { id: "failed", label: "Failed", countKey: "failed" },
] as const;

type DecisionRowKind = "chat" | "notify_dm" | "rule_skip";
export type DecisionFilter = (typeof DECISION_FILTERS)[number]["id"];

export type DecisionMachineRow = MachineRowBase<Status | "idle"> & {
  kind: DecisionRowKind;
  itemKey: string;
  badgeTone: "neutral" | "waiting" | "done" | "failed" | "skip";
  stages: StageNodeInfo[];
  sessionId: string | null;
  startId?: string;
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
  canResend: boolean;
};

export type DecisionCounts = Record<(typeof DECISION_FILTERS)[number]["countKey"], number>;

export type FlowMachineModel = {
  pendingRows: PendingMachineRow[];
  preRuleExits: PreRuleExitRow[];
  legacyRequests: FlowEvent[];
  decisionRows: DecisionMachineRow[];
  counts: DecisionCounts;
  pendingCount: number;
  debouncingCount: number | null;
  itemsTotal: number;
  eventsLoaded: number;
  eventsTotal: number;
  eventsCapped: boolean;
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

export function workersForSession(
  sessionId: string | null,
  swarmSnapshot: Snapshot | null,
  holdingIds?: ReadonlySet<string>,
): FlowWorkerSummary[] {
  const { info: session, agents } = agentsOf(swarmSnapshot, sessionId);
  const workers: FlowWorkerSummary[] = [];

  for (const agent of agents) {
    if (isChair(agent, session)) continue;

    // Derive display status from paneStatus while preserving terminal error markers and server-owned delivery holds.
    const liveStatus = paneStatus(agent);
    const status: PaneStatus = agent.state === "error" ? "error" : liveStatus;
    const alive = liveStatus !== "ended";

    workers.push({
      id: agent.id,
      role: agent.role || "worker",
      status,
      alive,
      holdsDelivery: alive && Boolean(holdingIds?.has(agent.id)),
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
