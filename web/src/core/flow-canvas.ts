// Entry point for Flow 4-stage Infinite Canvas graphs (focused item view + live worker nodes).

import { plural } from "./count";
import { sourceLabel } from "./flow";
import {
  isChatDecisionDisposition,
  stageHeading,
  type DecisionMachineRow,
  type FlowMachineModel,
  type FlowWorkerSummary,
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
  type CanvasWire,
  type ItemTargetRef,
  type LayoutOverrides,
} from "./flow-canvas-types";

export * from "./flow-canvas-types";
export * from "./flow-canvas-map";

const PENDING_CARD_W = 224;
const PENDING_CARD_H = 176;
const PENDING_ROW_Y = 72;
const PENDING_EVENT_X = 20;

const INDIVIDUAL_WORKER_LIMIT = 2;
const WORKER_SINGLE_W = 256;
const WORKER_GROUP_W = 320;
const WORKER_GAP_Y = 20;
const WORKER_DEFAULT_H = 210;
const WORKER_WAITING_H = 340;
const WIRE_ANCHOR_PAD = 24;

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
  overrides: LayoutOverrides,
): CanvasGraph {
  const evNode = applyPos({
    id: `ev:${row.id}`, kind: "event",
    x: PENDING_EVENT_X, y: PENDING_ROW_Y, w: PENDING_CARD_W, h: PENDING_CARD_H,
    title: stageHeading(1, "Incoming Event"),
    badge: sourceLabel(row.source), stageState: "done", tone: "done",
    rowId: row.id, itemKey: row.itemKey, detail: row.title, events: row.linkedEvents, pendingRow: row,
  }, overrides);

  const rulesNode = applyPos({
    id: `rules:${row.id}`, kind: "rules",
    x: 308, y: PENDING_ROW_Y, w: 248, h: PENDING_CARD_H,
    title: stageHeading(2), badge: row.badge, subtitle: row.status,
    stageState: row.track[1], tone: row.track[1] === "waiting" ? "waiting" : "focus",
    detail: row.detail, pendingRow: row,
  }, overrides);

  const chatNode = applyPos({
    id: `chat:${row.id}`, kind: "chat",
    x: 624, y: PENDING_ROW_Y, w: PENDING_CARD_W, h: PENDING_CARD_H,
    title: stageHeading(3, `Chat (${row.stages[2].headline.toLowerCase()})`), stageState: row.track[2], tone: "ghost",
    detail: row.stages[2].detail,
  }, overrides);

  const delivNode = applyPos({
    id: `deliver:${row.id}`, kind: "deliver",
    x: 912, y: PENDING_ROW_Y, w: PENDING_CARD_W, h: 148,
    title: stageHeading(4), subtitle: row.stages[3].headline, stageState: row.track[3], tone: "ghost",
    detail: row.stages[3].detail,
  }, overrides);

  const nodes: CanvasNode[] = [evNode];
  const wires: CanvasWire[] = [
    {
      id: "w-ev-rules",
      x1: evNode.x + evNode.w, y1: evNode.y + evNode.h / 2,
      x2: rulesNode.x, y2: rulesNode.y + rulesNode.h / 2,
      kind: "h", tone: "done", dashed: false,
      label: row.stages[0].connectorLabel,
    },
  ];

  const nextQueued = model.pendingRows.find((p) => p.id !== row.id && p.status !== "dispatching");
  if (nextQueued) {
    const qn = applyPos({
      id: `queued:${nextQueued.id}`, kind: "queued_next",
      x: PENDING_EVENT_X, y: 280, w: PENDING_CARD_W, h: 152,
      title: nextQueued.badge, badge: sourceLabel(nextQueued.source), stageState: nextQueued.track[1],
      tone: nextQueued.track[1] === "waiting" ? "waiting" : "focus",
      rowId: nextQueued.id, itemKey: nextQueued.itemKey, detail: nextQueued.title, pendingRow: nextQueued,
    }, overrides);

    nodes.push(qn);
    const gateY = qn.y + qn.h / 2;
    wires.push({
      id: "w-queued-gate", x1: qn.x + qn.w, y1: gateY, x2: rulesNode.x - 16, y2: gateY,
      kind: "gate", tone: "waiting", dashed: true, label: "held",
    });
  }

  nodes.push(rulesNode, chatNode, delivNode);

  wires.push(
    {
      id: "w-rules-chat",
      x1: rulesNode.x + rulesNode.w, y1: rulesNode.y + rulesNode.h / 2,
      x2: chatNode.x, y2: chatNode.y + chatNode.h / 2,
      kind: "h", tone: row.track[1] === "waiting" ? "waiting" : "muted", dashed: true,
      label: row.stages[1].connectorLabel,
    },
    {
      id: "w-chat-deliver",
      x1: chatNode.x + chatNode.w, y1: chatNode.y + chatNode.h / 2,
      x2: delivNode.x, y2: delivNode.y + delivNode.h / 2,
      kind: "h", tone: "muted", dashed: true, label: "next",
    },
  );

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
      title: `3${String.fromCharCode(97 + idx)}. ${w.id}`, subtitle: w.role,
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
  const hasActiveWorker = row.workers.some((w) => w.status === "working" || w.status === "blocked");

  const wg = applyPos({
    id: `workers-group:${row.id}`, kind: "workers_group", x: colX, y: nextY, w: WORKER_GROUP_W, h: 248,
    title: stageHeading(3, `Chat · Workers (${row.workers.length})`), subtitle: "failed first",
    stageState: failedCount > 0 ? "failed" : hasActiveWorker ? "working" : "done",
    tone: failedCount > 0 ? "failed" : "neutral", sessionId: row.sessionId, rowId: row.id, itemKey: row.itemKey, workers: row.workers,
  }, overrides);

  nodes.push(wg);
  wires.push({ id: "w-chat-workers", x1: chatNode.x + chatNode.w, y1: chatNode.y + 160, x2: wg.x, y2: wg.y + 120, kind: "h", tone: failedCount > 0 ? "failed" : "fg", dashed: false, label: plural(row.workers.length, "pane") });
  nextY += wg.h + WORKER_GAP_Y;

  const waitingWorker = row.workers.find((w) => w.status === "blocked");
  if (waitingWorker) {
    const wp = applyPos({
      id: `worker:${row.id}:${waitingWorker.id}`, kind: "worker", x: colX, y: nextY, w: WORKER_GROUP_W, h: WORKER_WAITING_H,
      title: `3w. ${waitingWorker.id} · Waiting`, subtitle: waitingWorker.role,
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

  const delivStage = row.stages[3];
  const held = row.holdingWorkers.length > 0;

  const delivNode = applyPos({
    id: `deliver:${row.id}`, kind: "deliver", x: colX, y: nextY,
    w: hasGroup ? WORKER_GROUP_W : WORKER_SINGLE_W, h: 148,
    title: stageHeading(4), subtitle: held ? "held" : delivStage.state,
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
    label: held ? "held" : row.stages[2].connectorLabel,
  });
}

function resolveDecisionForTarget(
  target: Extract<CanvasTarget, { kind: "item" }>,
  model: FlowMachineModel,
): DecisionMachineRow | undefined {
  const exact = model.decisionRows.find((r) => r.id === target.rowId);
  if (exact) {
    // Before attachment, only the original start can supply the first session ID.
    if (!target.sessionId && target.startId) return target.startId === exact.startId ? exact : undefined;
    return target.sessionId === undefined || target.sessionId === exact.sessionId ? exact : undefined;
  }
  const eventKey = target.eventKey;
  if (!eventKey) return undefined;

  // A missing event may have aged out of history. A later decision for the item is not a match.
  const standalone = model.decisionRows.find((r) => r.id === `skip:${eventKey}` || r.id === `notify:${eventKey}`);
  if (standalone) return standalone;

  // An item key survives replacement sessions. Events carry no session ID, so only
  // a complete history with one recorded spawn can identify a single generation.
  if (model.eventsCapped || model.eventsLoaded !== model.eventsTotal) return undefined;
  return model.decisionRows.find((row) => {
    if (row.kind !== "chat") return false;
    const decisions = row.linkedEvents.filter((e) => isChatDecisionDisposition(e.disposition));
    return decisions[0]?.disposition === "rule_spawned"
      && decisions.slice(1).every((e) => e.disposition === "rule_followup")
      && decisions.some((e) => e.event_key === eventKey);
  });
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

/** Resolves a transitioning queued item target to its current row so layout and map selection stay in sync. */
export function resolveCanvasTarget(target: CanvasTarget, model: FlowMachineModel): CanvasTarget {
  if (target.kind === "map") return target;
  const resolved = resolveItemTarget(target, model);
  if (!resolved) return target;
  // Keep the event key while the bridge is still attaching the session.
  if (resolved.kind === "decision" && resolved.row.kind === "chat" && !resolved.row.sessionId) return target;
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
    sessionId: node.sessionId,
    startId: node.startId,
  });
}

export function resolveMapSelection(selected: ItemTargetRef | null, model: FlowMachineModel): ItemTargetRef | null {
  if (!selected) return null;
  const resolved = resolveCanvasTarget({ kind: "item", ...selected }, model);
  return resolved.kind === "item" ? itemTargetRef(resolved) : selected;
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

// Differs from mapClusterAppearance: checks stage 3 (track[2]) so delivery_failed keeps Chat focused rather than red.
function chatNodeTone(row: DecisionMachineRow, chatBypassed: boolean): CanvasTone {
  if (row.isWaiting) return "waiting";
  if (row.track[2] === "failed") return "failed";
  return chatBypassed ? "ghost" : "focus";
}

function ruleWireTone(row: DecisionMachineRow, chatBypassed: boolean): CanvasWire["tone"] {
  if (row.isWaiting) return "waiting";
  return chatBypassed ? "muted" : "done";
}

export function buildItemCanvasGraph(
  target: Extract<CanvasTarget, { kind: "item" }>,
  model: FlowMachineModel,
  overrides: LayoutOverrides,
): CanvasGraph {
  const resolved = resolveItemTarget(target, model);
  if (!resolved) return { title: target.itemKey, nodes: [], wires: [], missing: true };
  if (resolved.kind === "pending") return buildPendingCanvas(resolved.row, model, overrides);

  const row = resolved.row;

  const evNode = applyPos({
    id: `ev:${row.id}`, kind: "event", x: 20, y: 52, w: 214, h: 274,
    title: stageHeading(1), badge: row.eventCount > 1 ? plural(row.eventCount, "event") : sourceLabel(row.source),
    stageState: row.track[0], tone: "done", rowId: row.id, itemKey: row.itemKey,
    sourceUrl: row.sourceUrl, detail: row.title, events: row.linkedEvents,
  }, overrides);

  const rulesNode = applyPos({
    id: `rules:${row.id}`, kind: "rules", x: 298, y: 120, w: 206, h: 164,
    title: stageHeading(2), badge: row.badge, stageState: row.track[1],
    tone: row.track[1] === "ended" ? "ghost" : "done",
    detail: row.stages[1].headline, workspace: row.workspace,
  }, overrides);

  const chatBypassed = row.track[2] === "bypass";
  const chatNode = applyPos({
    id: `chat:${row.id}`, kind: "chat", x: 572, y: 52, w: 386, h: chatBypassed ? 180 : 596,
    title: stageHeading(3, chatBypassed ? "Chat (bypassed)" : `Chat · ${row.title}`), subtitle: row.badge,
    stageState: row.track[2], tone: chatNodeTone(row, chatBypassed),
    rowId: row.id, itemKey: row.itemKey, sessionId: row.sessionId, agentId: "chair",
    workspace: row.workspace, detail: row.detail,
  }, overrides);

  const nodes: CanvasNode[] = [evNode, rulesNode, chatNode];
  const wires: CanvasWire[] = [
    { id: "w-ev-rules", x1: evNode.x + evNode.w, y1: evNode.y + 110, x2: rulesNode.x, y2: rulesNode.y + rulesNode.h / 2, kind: "h", tone: "done", dashed: false, label: row.stages[0].connectorLabel },
    { id: "w-rules-chat", x1: rulesNode.x + rulesNode.w, y1: rulesNode.y + rulesNode.h / 2, x2: chatNode.x, y2: chatNode.y + (chatBypassed ? 90 : 250), kind: "h", tone: ruleWireTone(row, chatBypassed), dashed: chatBypassed, label: row.stages[1].connectorLabel },
  ];

  appendWorkerAndDeliverNodes(row, chatNode, nodes, wires, overrides);
  return { title: row.title, nodes, wires };
}

export function buildGraphForTarget(
  target: CanvasTarget,
  model: FlowMachineModel,
  selectedRowId: string | null,
  overrides: LayoutOverrides,
): CanvasGraph {
  return target.kind === "map"
    ? buildMapCanvasGraph(model, selectedRowId, overrides)
    : buildItemCanvasGraph(target, model, overrides);
}
