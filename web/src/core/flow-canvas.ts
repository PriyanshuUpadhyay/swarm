// Entry point for Flow Infinite Canvas graphs (5A focused item view + 6A live nodes).

import { plural } from "./count";
import { sourceLabel } from "./flow";
import {
  isChatDecisionDisposition,
  LEAD_BRANCHES,
  stageHeading,
  triggerKeyOf,
  type DecisionMachineRow,
  type FlowMachineModel,
  type FlowWorkerSummary,
  type LeadBranch,
  type PendingMachineRow,
  type StageState,
} from "./flow-machine";
import type { PaneStatus } from "./panes";
import { buildMapCanvasGraph } from "./flow-canvas-map";
import {
  applyPos,
  decisionTarget,
  itemTargetRef,
  pendingTarget,
  resolveInitialCanvasTarget,
  type CanvasGraph,
  type CanvasNode,
  type CanvasTarget,
  type CanvasTone,
  type CanvasViewport,
  type CanvasWire,
  type ItemTargetRef,
  type LayoutOverrides,
} from "./flow-canvas-types";

export * from "./flow-canvas-types";
export * from "./flow-canvas-map";

const INDIVIDUAL_WORKER_LIMIT = 2;
const WORKER_SINGLE_W = 256;
const WORKER_GROUP_W = 320;
const WORKER_GAP_Y = 20;
const WORKER_DEFAULT_H = 210;
const WORKER_WAITING_H = 340;
const WIRE_ANCHOR_PAD = 24;

type CandidateSpec = { wireLabel: string; title: string; detail: string };

const LEAD_CANDIDATES: Record<LeadBranch, CandidateSpec> = {
  spawn: { wireLabel: "spawn", title: stageHeading(3, "Candidate: Spawn chat"), detail: "Opens new worktree + Chair chat" },
  followup: { wireLabel: "follow", title: stageHeading(3, "Candidate: Follow up"), detail: "Reopens existing session if related" },
  "notify-dm": { wireLabel: "DM", title: stageHeading(3, "Candidate: Notify DM"), detail: "Direct reply, no worktree chat" },
  skip: { wireLabel: "skip", title: stageHeading(3, "Candidate: Skip"), detail: "Terminal · logs short reason" },
};

const WORKER_TONE: Record<PaneStatus, CanvasTone> = {
  error: "failed",
  blocked: "waiting",
  working: "neutral",
  done: "done",
  ended: "ghost",
};

const WORKER_STAGE: Record<PaneStatus, StageState> = {
  error: "failed",
  blocked: "waiting",
  working: "working",
  done: "done",
  ended: "ended",
};

const WORKER_WIRE_TONE: Record<PaneStatus, CanvasWire["tone"]> = {
  error: "failed",
  blocked: "waiting",
  working: "fg",
  done: "done",
  ended: "muted",
};

function buildPendingCanvas(
  row: PendingMachineRow,
  model: FlowMachineModel,
  leadSessionId: string | null,
  overrides: LayoutOverrides,
): CanvasGraph {
  const evNode = applyPos({
    id: `ev:${row.id}`, kind: "event", x: 20, y: 72, w: 224, h: 176,
    title: stageHeading(1, row.kind === "sent" ? "Sent to Lead" : "Incoming Event"),
    badge: sourceLabel(row.source), stageState: "done", tone: "done",
    rowId: row.id, itemKey: row.itemKey, detail: row.title, events: row.linkedEvents, pendingRow: row,
  }, overrides);

  const leadNode = applyPos({
    id: "lead:shared", kind: "lead", x: 312, y: 52, w: 396, h: 530,
    title: stageHeading(2, "Shared Flow Lead"), subtitle: row.kind === "sent" ? "active" : "queued",
    stageState: row.track[1], tone: "focus", sessionId: leadSessionId, agentId: "chair",
    detail: "Message shared Flow Lead (next turn; does not override in-flight decision)", pendingRow: row,
  }, overrides);

  const nodes: CanvasNode[] = [evNode];
  const wires: CanvasWire[] = [
    { id: "w-ev-lead", x1: evNode.x + evNode.w, y1: evNode.y + 84, x2: leadNode.x, y2: leadNode.y + 180, kind: "h", tone: "done", dashed: false, label: row.kind === "sent" ? "sent" : "queue" },
  ];

  // Only show another queued (not already sent) item behind the held gate.
  const nextQueued = model.pendingRows.find((p) => p.kind === "pending" && p.id !== row.id);
  if (nextQueued) {
    const qn = applyPos({
      id: `queued:${nextQueued.id}`, kind: "queued_next", x: 20, y: 280, w: 224, h: 152,
      title: "Queued next", badge: sourceLabel(nextQueued.source), stageState: "waiting", tone: "waiting",
      rowId: nextQueued.id, itemKey: nextQueued.itemKey, detail: nextQueued.title, pendingRow: nextQueued,
    }, overrides);

    nodes.push(qn);
    wires.push({ id: "w-queued-gate", x1: qn.x + qn.w, y1: qn.y + 76, x2: leadNode.x - 16, y2: qn.y + 76, kind: "gate", tone: "waiting", dashed: true, label: "held" });
  }
  nodes.push(leadNode);

  LEAD_BRANCHES.forEach((branch, i) => {
    const outcome = LEAD_CANDIDATES[branch];
    const cn = applyPos({
      id: `cand:${outcome.wireLabel}`, kind: "candidate", x: 786, y: 52 + i * 136, w: 344, h: 112,
      title: outcome.title, subtitle: `flow_ctl ${branch}`, stageState: "todo", tone: "ghost", detail: outcome.detail,
    }, overrides);

    nodes.push(cn);
    wires.push({
      id: `w-lead-${outcome.wireLabel}`, x1: leadNode.x + leadNode.w, y1: leadNode.y + 110 + i * 96,
      x2: cn.x, y2: cn.y + cn.h / 2, kind: "h", tone: "muted", dashed: true, label: `${outcome.wireLabel}?`,
    });
  });

  return { title: row.title, nodes, wires };
}

function appendIndividualWorkers(
  row: DecisionMachineRow,
  chatNode: CanvasNode,
  colX: number,
  nodes: CanvasNode[],
  wires: CanvasWire[],
  overrides: LayoutOverrides,
): number {
  let nextY = 52;

  row.workers.forEach((w: FlowWorkerSummary, idx: number) => {
    const cardH = w.status === "blocked" ? WORKER_WAITING_H : WORKER_DEFAULT_H;
    const wn = applyPos({
      id: `worker:${row.id}:${w.id}`, kind: "worker", x: colX, y: nextY, w: WORKER_SINGLE_W, h: cardH,
      title: `4${String.fromCharCode(97 + idx)}. ${w.id}`, subtitle: w.role,
      stageState: WORKER_STAGE[w.status], tone: WORKER_TONE[w.status],
      sessionId: row.sessionId, agentId: w.id, rowId: row.id, itemKey: row.itemKey, workers: [w],
    }, overrides);

    nodes.push(wn);
    wires.push({
      id: `w-chat-worker-${w.id}`, x1: chatNode.x + chatNode.w, y1: chatNode.y + 140 + idx * 170,
      x2: wn.x, y2: wn.y + wn.h / 2, kind: "h",
      tone: WORKER_WIRE_TONE[w.status], dashed: false,
      label: w.status === "done" ? "done" : w.status === "blocked" ? "wait" : "pane",
    });
    nextY += wn.h + WORKER_GAP_Y;
  });

  return nextY;
}

function appendGroupedWorkers(
  row: DecisionMachineRow,
  chatNode: CanvasNode,
  colX: number,
  nodes: CanvasNode[],
  wires: CanvasWire[],
  overrides: LayoutOverrides,
): number {
  let nextY = 52;
  const failedCount = row.workers.filter((w) => w.status === "error").length;

  const wg = applyPos({
    id: `workers-group:${row.id}`, kind: "workers_group", x: colX, y: nextY, w: WORKER_GROUP_W, h: 248,
    title: stageHeading(4, `Chat · Workers (${row.workers.length})`), subtitle: "failed first",
    stageState: failedCount > 0 ? "failed" : row.holdingWorkers.length > 0 ? "working" : "done",
    tone: failedCount > 0 ? "failed" : "neutral", sessionId: row.sessionId, rowId: row.id, itemKey: row.itemKey, workers: row.workers,
  }, overrides);

  nodes.push(wg);
  wires.push({ id: "w-chat-workers", x1: chatNode.x + chatNode.w, y1: chatNode.y + 160, x2: wg.x, y2: wg.y + 120, kind: "h", tone: failedCount > 0 ? "failed" : "fg", dashed: false, label: plural(row.workers.length, "pane") });
  nextY += wg.h + WORKER_GAP_Y;

  const waitingWorker = row.workers.find((w) => w.status === "blocked");
  if (waitingWorker) {
    const wp = applyPos({
      id: `worker:${row.id}:${waitingWorker.id}`, kind: "worker", x: colX, y: nextY, w: WORKER_GROUP_W, h: WORKER_WAITING_H,
      title: `4w. ${waitingWorker.id} · Waiting`, subtitle: waitingWorker.role,
      stageState: "waiting", tone: "waiting", sessionId: row.sessionId, agentId: waitingWorker.id, rowId: row.id, itemKey: row.itemKey, workers: [waitingWorker],
    }, overrides);

    nodes.push(wp);
    wires.push({ id: `w-chat-perm-${waitingWorker.id}`, x1: chatNode.x + chatNode.w, y1: chatNode.y + 380, x2: wp.x, y2: wp.y + wp.h / 2, kind: "h", tone: "waiting", dashed: false, label: "wait" });
    nextY += wp.h + WORKER_GAP_Y;
  }

  return nextY;
}

function deliverTone(state: StageState): CanvasTone {
  switch (state) {
    case "failed": return "failed";
    case "bypass": return "ghost";
    case "done": return "done";
    case "working":
    case "waiting":
    case "ended":
    case "todo":
      return "neutral";
  }
}

function appendWorkerAndDeliverNodes(
  row: DecisionMachineRow,
  chatNode: CanvasNode,
  nodes: CanvasNode[],
  wires: CanvasWire[],
  overrides: LayoutOverrides,
): void {
  const colX = chatNode.x + chatNode.w + 68;
  const hasGroup = row.workers.length > INDIVIDUAL_WORKER_LIMIT;
  const nextY = row.workers.length === 0
    ? 170
    : hasGroup
      ? appendGroupedWorkers(row, chatNode, colX, nodes, wires, overrides)
      : appendIndividualWorkers(row, chatNode, colX, nodes, wires, overrides);

  const delivStage = row.stages[4];
  const held = row.holdingWorkers.length > 0;

  const delivNode = applyPos({
    id: `deliver:${row.id}`, kind: "deliver", x: colX, y: nextY,
    w: hasGroup ? WORKER_GROUP_W : WORKER_SINGLE_W, h: 148,
    title: stageHeading(5), subtitle: held ? "held" : delivStage.state,
    stageState: delivStage.state, tone: deliverTone(delivStage.state),
    detail: delivStage.headline, draftPrUrl: row.draftPrUrl, holdingWorkers: row.holdingWorkers,
  }, overrides);

  nodes.push(delivNode);
  const wireTone: CanvasWire["tone"] = held ? "waiting" : delivStage.state === "failed" ? "failed" : delivStage.state === "done" ? "done" : "muted";
  // Bound the wire start inside both vertical edges of Chat even when the user drags Chat below Deliver.
  const chatAnchorY = Math.max(
    chatNode.y + WIRE_ANCHOR_PAD,
    Math.min(chatNode.y + chatNode.h - WIRE_ANCHOR_PAD, delivNode.y + delivNode.h / 2),
  );

  wires.push({
    id: "w-chat-deliver", x1: chatNode.x + chatNode.w, y1: chatAnchorY,
    x2: delivNode.x, y2: delivNode.y + delivNode.h / 2, kind: "h", tone: wireTone,
    dashed: held || delivStage.state === "todo" || delivStage.state === "bypass",
    label: held ? "held" : row.stages[3].connectorLabel,
  });
}

function matchedDecisionTime(row: DecisionMachineRow, itemKey: string, minTs: number): number | null {
  if (row.kind !== "chat") {
    // Standalone skip/notify rows already paired to another intake must never absorb a different off-page handoff.
    if (row.matchedIntakeKeys.length > 0) return null;
    return row.itemKey === itemKey && row.leadDecisionUnixSecs >= minTs ? row.leadDecisionUnixSecs : null;
  }

  // Match strictly on the trigger key and exclude chat decisions already paired to another intake event.
  const chatDecisions = row.linkedEvents.filter((e) => isChatDecisionDisposition(e.disposition));
  const ownDecision = chatDecisions.find(
    (e) => e.received_unix_secs >= minTs
      && !e.matched_intake_key
      && triggerKeyOf(e) === itemKey,
  );
  if (ownDecision) return ownDecision.received_unix_secs;

  return chatDecisions.length === 0 && row.itemKey === itemKey && row.leadDecisionUnixSecs >= minTs
    ? row.leadDecisionUnixSecs
    : null;
}

function resolveDecisionForTarget(
  target: Extract<CanvasTarget, { kind: "item" }>,
  model: FlowMachineModel,
): DecisionMachineRow | undefined {
  const exact = model.decisionRows.find((r) => r.id === target.rowId);
  if (exact) return exact;
  const eventKey = target.eventKey;
  if (!eventKey) return undefined;

  // Prefer the decision explicitly paired 1-to-1 with this intake event_key before falling back to timestamps.
  const paired = model.decisionRows.find((r) => r.matchedIntakeKeys.includes(eventKey));
  if (paired) return paired;

  // Never fall back to timestamp matching a later revision's decision when this event already hit a terminal pre-Lead exit.
  if (model.preLeadExits.some((e) => e.id === `exit:${eventKey}`)) return undefined;

  const minTs = target.handoffUnixSecs ?? 0;
  const matches: { row: DecisionMachineRow; ts: number }[] = [];

  for (const row of model.decisionRows) {
    const ts = matchedDecisionTime(row, target.itemKey, minTs);
    if (ts !== null) matches.push({ row, ts });
  }

  matches.sort((a, b) => a.ts - b.ts);
  return matches[0]?.row;
}

type ResolvedItem =
  | { kind: "pending"; row: PendingMachineRow }
  | { kind: "decision"; row: DecisionMachineRow };

function resolveItemTarget(
  target: Extract<CanvasTarget, { kind: "item" }>,
  model: FlowMachineModel,
): ResolvedItem | null {
  const pending = model.pendingRows.find((r) => r.id === target.rowId)
    ?? (target.eventKey ? model.pendingRows.find((r) => r.eventKey === target.eventKey) : undefined);
  if (pending) return { kind: "pending", row: pending };

  const decision = resolveDecisionForTarget(target, model);
  return decision ? { kind: "decision", row: decision } : null;
}

/** Resolves a transitioning pending/sent item target to its current row so layout and map selection stay in sync. */
export function resolveCanvasTarget(target: CanvasTarget, model: FlowMachineModel): CanvasTarget {
  if (target.kind === "map") return target;
  const resolved = resolveItemTarget(target, model);
  if (!resolved) return target;
  return resolved.kind === "pending" ? pendingTarget(resolved.row) : decisionTarget(resolved.row);
}

export function initialSelectedMapRow(target: CanvasTarget): ItemTargetRef | null {
  return target.kind === "map" ? (target.selected ?? null) : null;
}

export function mapNodeTargetRef(node: CanvasNode): ItemTargetRef | null {
  if (!node.rowId || !node.itemKey) return null;
  return itemTargetRef({
    rowId: node.rowId,
    itemKey: node.itemKey,
    eventKey: node.eventKey,
    handoffUnixSecs: node.handoffUnixSecs,
  });
}

export function resolveMapSelection(selected: ItemTargetRef | null, model: FlowMachineModel): ItemTargetRef | null {
  if (!selected) return null;
  const resolved = resolveCanvasTarget({ kind: "item", ...selected }, model);
  return resolved.kind === "item" ? itemTargetRef(resolved) : selected;
}

export function isNodeOutsideStage(
  node: Pick<CanvasNode, "x" | "y" | "w" | "h">,
  viewport: CanvasViewport,
  stageW: number,
  stageH: number,
): boolean {
  const left = viewport.x + node.x * viewport.zoom;
  const top = viewport.y + node.y * viewport.zoom;
  const right = left + node.w * viewport.zoom;
  const bottom = top + node.h * viewport.zoom;
  return right < 0 || left > stageW || bottom < 0 || top > stageH;
}

export function nextScopeTarget(
  target: CanvasTarget,
  selectedMapRow: ItemTargetRef | null,
  model: FlowMachineModel,
): CanvasTarget {
  if (target.kind !== "map") return { kind: "map", selected: itemTargetRef(target) };
  if (selectedMapRow) return { kind: "item", ...selectedMapRow };
  return resolveInitialCanvasTarget(model);
}

// Differs from mapClusterAppearance: checks stage 4 (track[3]) so delivery_failed keeps Chat focused rather than red.
function chatNodeTone(row: DecisionMachineRow, chatBypassed: boolean): CanvasTone {
  if (row.isWaiting) return "waiting";
  if (row.track[3] === "failed") return "failed";
  return chatBypassed ? "ghost" : "focus";
}

function decisionWireTone(row: DecisionMachineRow, chatBypassed: boolean): CanvasWire["tone"] {
  if (row.isWaiting) return "waiting";
  return chatBypassed ? "muted" : "done";
}

export function buildItemCanvasGraph(
  target: Extract<CanvasTarget, { kind: "item" }>,
  model: FlowMachineModel,
  leadSessionId: string | null,
  overrides: LayoutOverrides,
): CanvasGraph {
  const resolved = resolveItemTarget(target, model);
  if (!resolved) return { title: target.itemKey, nodes: [], wires: [], missing: true };
  if (resolved.kind === "pending") return buildPendingCanvas(resolved.row, model, leadSessionId, overrides);

  const row = resolved.row;

  const evNode = applyPos({
    id: `ev:${row.id}`, kind: "event", x: 20, y: 52, w: 214, h: 274,
    title: stageHeading(1), badge: row.eventCount > 1 ? plural(row.eventCount, "event") : sourceLabel(row.source),
    stageState: row.track[0], tone: "done", rowId: row.id, itemKey: row.itemKey,
    sourceUrl: row.sourceUrl, detail: row.title, events: row.linkedEvents,
  }, overrides);

  const leadNode = applyPos({
    id: `lead:${row.id}`, kind: "lead", x: 298, y: 52, w: 196, h: 192,
    title: stageHeading(2, "Flow Lead"), stageState: row.track[1], tone: "done",
    sessionId: leadSessionId, detail: row.stages[1].detail,
  }, overrides);

  const decNode = applyPos({
    id: `dec:${row.id}`, kind: "decision", x: 298, y: 292, w: 196, h: 146,
    title: stageHeading(3), badge: row.badge, stageState: row.track[2],
    tone: row.track[2] === "ended" ? "ghost" : "done",
    detail: row.stages[2].headline, workspace: row.workspace,
  }, overrides);

  const chatBypassed = row.track[3] === "bypass";
  const chatNode = applyPos({
    id: `chat:${row.id}`, kind: "chat", x: 562, y: 52, w: 386, h: chatBypassed ? 180 : 596,
    title: stageHeading(4, chatBypassed ? "Chat (bypassed)" : `Chat · ${row.title}`), subtitle: row.badge,
    stageState: row.track[3], tone: chatNodeTone(row, chatBypassed),
    rowId: row.id, itemKey: row.itemKey, sessionId: row.sessionId, agentId: "chair",
    workspace: row.workspace, detail: row.detail,
  }, overrides);

  const nodes: CanvasNode[] = [evNode, leadNode, decNode, chatNode];
  const wires: CanvasWire[] = [
    { id: "w-ev-lead", x1: evNode.x + evNode.w, y1: evNode.y + 110, x2: leadNode.x, y2: leadNode.y + 96, kind: "h", tone: "done", dashed: false, label: row.stages[0].connectorLabel },
    { id: "w-lead-dec", x1: leadNode.x + leadNode.w / 2, y1: leadNode.y + leadNode.h, x2: decNode.x + decNode.w / 2, y2: decNode.y, kind: "v", tone: row.track[2] === "ended" ? "muted" : "done", dashed: false, label: "pick" },
    { id: "w-dec-chat", x1: decNode.x + decNode.w, y1: decNode.y + 72, x2: chatNode.x, y2: chatNode.y + (chatBypassed ? 90 : 250), kind: "h", tone: decisionWireTone(row, chatBypassed), dashed: chatBypassed, label: row.stages[2].connectorLabel },
  ];

  appendWorkerAndDeliverNodes(row, chatNode, nodes, wires, overrides);
  return { title: row.title, nodes, wires };
}

export function buildGraphForTarget(
  target: CanvasTarget,
  model: FlowMachineModel,
  selectedRowId: string | null,
  leadSessionId: string | null,
  overrides: LayoutOverrides,
): CanvasGraph {
  return target.kind === "map"
    ? buildMapCanvasGraph(model, selectedRowId, leadSessionId, overrides)
    : buildItemCanvasGraph(target, model, leadSessionId, overrides);
}
