// Shared types and selectors for the Flow 5-stage state machine (1B/2A/3A/4A and 5A/6A).

import type { Snapshot } from "./api";
import { SKIP_PREFIX, type FlowEvent } from "./flow";
import type { Status } from "./nav";
import { agentsOf, chairOfSession, isChair, paneStatus, type PaneStatus } from "./panes";

export const FLOW_STAGES = ["Event", "Lead", "Decision", "Chat", "Deliver"] as const;
type StageName = (typeof FLOW_STAGES)[number];
type StageStep = 1 | 2 | 3 | 4 | 5;
export type StageState = "done" | "working" | "waiting" | "failed" | "ended" | "bypass" | "todo";
export type StageTrack = [StageState, StageState, StageState, StageState, StageState];

export const LEAD_BRANCHES = ["spawn", "followup", "notify-dm", "skip"] as const;
export type LeadBranch = (typeof LEAD_BRANCHES)[number];

export type ChatDecisionMeta = {
  leadDetail: string;
  leadConn: string;
  decisionLabel: string;
  decisionConn: string;
};

// Single source of truth for chat-creating Lead dispositions and their stage copy/connectors.
export const CHAT_DECISION_META: Record<string, ChatDecisionMeta> = {
  lead_spawned: { leadDetail: "Triaged trigger", leadConn: "spawn", decisionLabel: "Spawn worktree chat", decisionConn: "open" },
  lead_followup: { leadDetail: "Matched open session", leadConn: "follow", decisionLabel: "Follow up existing chat", decisionConn: "reopen" },
  review_chat_starting: { leadDetail: "Started PR review", leadConn: "spawn", decisionLabel: "Review started", decisionConn: "open" },
};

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

export function isIntakeDisposition(disposition: string): boolean {
  return disposition === "sent_to_lead" || disposition === "queued_for_lead";
}

export function isChatDecisionDisposition(disposition: string): boolean {
  return Object.hasOwn(CHAT_DECISION_META, disposition);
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
  kind: "pending" | "sent";
  stalled: boolean;
  canDismiss: boolean;
  itemKey: string;
  stages: StageNodeInfo[];
  linkedEvents: FlowEvent[];
};

export type PreLeadExitRow = MachineRowBase & {
  eventKey: string;
  canResend: boolean;
};

export const DECISION_FILTERS = [
  { id: "all", label: "All", countKey: "all" },
  { id: "active", label: "Active", countKey: "active" },
  { id: "needs_input", label: "Needs input", countKey: "needsInput" },
  { id: "failed", label: "Failed", countKey: "failed" },
] as const;

type DecisionRowKind = "chat" | "notify_dm" | "lead_skip";
export type DecisionFilter = (typeof DECISION_FILTERS)[number]["id"];

export type DecisionMachineRow = MachineRowBase<Status | "idle"> & {
  kind: DecisionRowKind;
  itemKey: string;
  badgeTone: "neutral" | "waiting" | "done" | "failed" | "skip";
  leadDecisionUnixSecs: number;
  stages: StageNodeInfo[];
  sessionId: string | null;
  workspace: string | null;
  sourceUrl: string | null;
  draftPrUrl: string | null;
  linkedEvents: FlowEvent[];
  matchedIntakeKeys: string[];
  eventCount: number;
  workers: FlowWorkerSummary[];
  holdingWorkers: FlowWorkerSummary[];
  isActive: boolean;
  isWaiting: boolean;
  isFailed: boolean;
  isSkipped: boolean;
};

export type DecisionCounts = Record<(typeof DECISION_FILTERS)[number]["countKey"], number>;

export type FlowMachineModel = {
  pendingRows: PendingMachineRow[];
  preLeadExits: PreLeadExitRow[];
  decisionRows: DecisionMachineRow[];
  counts: DecisionCounts;
  leadStatus: LeadChairLiveStatus;
  pendingCount: number;
  sentCount: number;
  stalledCount: number;
  sentCapped: boolean;
  itemsTotal: number;
  eventsLoaded: number;
  eventsTotal: number;
  eventsCapped: boolean;
};

export type LeadChairLiveStatus = "working" | "blocked" | "idle" | "unknown";

export type PendingLeadPhase = "queued" | "idle" | "waiting" | "active";

export function pendingLeadPhase(
  row: Pick<PendingMachineRow, "kind" | "stalled" | "track">,
): PendingLeadPhase {
  if (row.kind === "pending") return "queued";
  if (row.stalled) return "idle";
  if (row.track[1] === "waiting") return "waiting";
  return "active";
}

export function matchedKeysOfEvent(ev: FlowEvent): string[] {
  if (ev.matched_intake_keys?.length) return ev.matched_intake_keys;
  return ev.matched_intake_key ? [ev.matched_intake_key] : [];
}

export function leadChairLiveStatus(
  leadSessionId: string | null,
  swarmSnapshot: Snapshot | null,
): LeadChairLiveStatus {
  if (!swarmSnapshot) return "unknown";

  const chair = chairOfSession(swarmSnapshot, leadSessionId);
  if (!chair) return "idle";

  const status = paneStatus(chair);
  if (status === "working") return "working";
  if (status === "blocked") return "blocked";
  return "idle";
}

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

export function triggerKeyOf(event: FlowEvent): string | null {
  return event.trigger_key ?? itemKeyOfEvent(event);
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
