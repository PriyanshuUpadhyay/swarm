// All-Flow map graph builder (C4) and initial canvas target resolution (5A).

import { plural } from "./count";
import { sourceLabel } from "./flow";
import type { DecisionMachineRow, FlowMachineModel, StageState } from "./flow-machine";
import {
  applyPos,
  type CanvasGraph,
  type CanvasNode,
  type CanvasTarget,
  type CanvasTone,
  type CanvasWire,
  type LayoutOverrides,
} from "./flow-canvas-types";

const MAP_LEFT_X = 18;
const MAP_HUB_X = 300;
const MAP_HUB_Y = 196;
const MAP_CLUSTER_X = 604;
const MAP_TOP_Y = 48;
const MAP_EVENT_W = 204;
const MAP_EVENT_H = 92;
const MAP_EVENT_STEP_Y = 110;
const MAP_CLUSTER_W = 470;
const MAP_CLUSTER_H = 116;
const MAP_CLUSTER_STEP_Y = 134;

export function resolveInitialCanvasTarget(model: FlowMachineModel): CanvasTarget {
  // decisionRows is already sorted waiting -> active -> failed -> rest by buildFlowMachine.
  const topDecision = model.decisionRows.at(0);
  if (topDecision && (topDecision.isWaiting || topDecision.isActive)) {
    return { kind: "item", rowId: topDecision.id, itemKey: topDecision.itemKey };
  }

  const topPending = model.pendingRows.at(0);
  if (topPending) return { kind: "item", rowId: topPending.id, itemKey: topPending.itemKey };

  if (topDecision) return { kind: "item", rowId: topDecision.id, itemKey: topDecision.itemKey };
  return { kind: "map" };
}

function mapClusterAppearance(
  row: DecisionMachineRow,
  sel: boolean,
): { stageState: StageState; tone: CanvasTone; wireTone: CanvasWire["tone"] } {
  if (row.isWaiting) return { stageState: "waiting", tone: "waiting", wireTone: "waiting" };
  if (row.isFailed) return { stageState: "failed", tone: "failed", wireTone: "failed" };
  if (row.isActive) return { stageState: "working", tone: sel ? "focus" : "dim", wireTone: sel ? "done" : "muted" };
  if (row.isSkipped) return { stageState: "ended", tone: "ghost", wireTone: "muted" };
  return { stageState: "done", tone: sel ? "focus" : "dim", wireTone: sel ? "done" : "muted" };
}

function mapClusterTitle(row: DecisionMachineRow): string {
  if (row.kind === "lead_skip") return `3. ${row.badge} · ${row.title}`;
  if (row.kind === "notify_dm") return `5. ${row.badge} · ${row.title}`;
  return `4. ${row.title}`;
}

type MapBuildCtx = {
  selected: string | null;
  hub: CanvasNode;
  overrides: LayoutOverrides;
  nodes: CanvasNode[];
  wires: CanvasWire[];
};

function appendMapPending(
  model: FlowMachineModel,
  ctx: MapBuildCtx,
): number {
  let leftY = MAP_TOP_Y;

  for (const p of model.pendingRows) {
    const isQueued = p.kind === "pending";
    const ev = applyPos({
      id: `map-ev:${p.id}`, kind: "map_event", x: MAP_LEFT_X, y: leftY, w: MAP_EVENT_W, h: MAP_EVENT_H,
      title: sourceLabel(p.source), subtitle: p.badge, detail: p.title,
      stageState: p.track[1], tone: isQueued ? "waiting" : "focus",
      selected: p.id === ctx.selected, rowId: p.id, itemKey: p.itemKey,
    }, ctx.overrides);

    ctx.nodes.push(ev);
    ctx.wires.push({
      id: `mw-in-${p.id}`, x1: ev.x + ev.w, y1: ev.y + MAP_EVENT_H / 2,
      x2: isQueued ? ctx.hub.x - 16 : ctx.hub.x, y2: isQueued ? ev.y + MAP_EVENT_H / 2 : ctx.hub.y + 64,
      kind: isQueued ? "gate" : "h", tone: isQueued ? "waiting" : "done",
      dashed: isQueued, label: isQueued ? "queued" : "sent",
    });
    leftY += MAP_EVENT_STEP_Y;
  }

  return leftY;
}

function appendMapDecision(
  row: DecisionMachineRow,
  idx: number,
  leftY: number,
  ctx: MapBuildCtx,
): void {
  const sel = row.id === ctx.selected;
  const ev = applyPos({
    id: `map-ev:${row.id}`, kind: "map_event", x: MAP_LEFT_X, y: leftY, w: MAP_EVENT_W, h: MAP_EVENT_H,
    title: sourceLabel(row.source),
    subtitle: row.linkedEvents.length === 0 ? "no linked ev" : `${row.eventCount} ev`,
    detail: row.title,
    stageState: row.linkedEvents.length === 0 ? "ended" : "done",
    tone: sel ? "focus" : "dim", selected: sel, rowId: row.id, itemKey: row.itemKey,
  }, ctx.overrides);

  ctx.nodes.push(ev);
  ctx.wires.push({
    id: `mw-in-${row.id}`, x1: ev.x + ev.w, y1: ev.y + MAP_EVENT_H / 2,
    x2: ctx.hub.x, y2: ctx.hub.y + Math.min(ctx.hub.h - 24, 56 + idx * 32),
    kind: "h", tone: sel ? "done" : "muted", dashed: row.linkedEvents.length === 0,
  });

  const look = mapClusterAppearance(row, sel);
  const cluster = applyPos({
    id: `map-cl:${row.id}`, kind: "map_cluster", x: MAP_CLUSTER_X, y: MAP_TOP_Y + idx * MAP_CLUSTER_STEP_Y,
    w: MAP_CLUSTER_W, h: MAP_CLUSTER_H,
    title: mapClusterTitle(row),
    badge: row.badge,
    subtitle: row.workers.length > 0 ? plural(row.workers.length, "pane") : undefined,
    stageState: look.stageState, tone: look.tone, selected: sel,
    rowId: row.id, itemKey: row.itemKey, detail: row.detail, decisionRow: row,
  }, ctx.overrides);

  ctx.nodes.push(cluster);
  ctx.wires.push({
    id: `mw-out-${row.id}`, x1: ctx.hub.x + ctx.hub.w, y1: ctx.hub.y + Math.min(ctx.hub.h - 24, 48 + idx * 32),
    x2: cluster.x, y2: cluster.y + cluster.h / 2, kind: "h",
    tone: look.wireTone, dashed: row.isSkipped, label: row.stages[1].connectorLabel,
  });
}

export function buildMapCanvasGraph(
  model: FlowMachineModel,
  selectedRowId: string | null,
  leadSessionId: string | null,
  overrides: LayoutOverrides = {},
): CanvasGraph {
  const hub = applyPos({
    id: "map:hub", kind: "hub", x: MAP_HUB_X, y: MAP_HUB_Y, w: 224, h: 236, title: "2. Flow Lead Hub",
    stageState: model.counts.active > 0 || model.sentCount > 0 ? "working" : "done",
    tone: "focus", sessionId: leadSessionId,
    hubCounts: {
      pending: model.pendingCount, sent: model.sentCount, active: model.counts.active,
      waiting: model.counts.needsInput, eventsLoaded: model.eventsLoaded,
    },
  }, overrides);

  const selected = selectedRowId ?? model.decisionRows.at(0)?.id ?? model.pendingRows.at(0)?.id ?? null;
  const ctx: MapBuildCtx = { selected, hub, overrides, nodes: [hub], wires: [] };

  let leftY = appendMapPending(model, ctx);
  model.decisionRows.forEach((row, idx) => {
    appendMapDecision(row, idx, leftY, ctx);
    leftY += MAP_EVENT_STEP_Y;
  });

  return { title: "All-Flow Canvas", nodes: ctx.nodes, wires: ctx.wires };
}
