// All-Flow map graph builder: maps every queued event and rule decision around the Rules Hub.

import { plural } from "./count";
import { sourceLabel } from "./flow";
import {
  stageHeading,
  type DecisionMachineRow,
  type FlowMachineModel,
  type StageState,
} from "./flow-machine";
import {
  applyPos,
  resolveInitialCanvasTarget,
  type CanvasGraph,
  type CanvasNode,
  type CanvasTone,
  type CanvasWire,
  type LayoutOverrides,
} from "./flow-canvas-types";

const MAP_LEFT_X = 18;
const MAP_HUB_X = 300;
const MAP_HUB_Y = 196;
const MAP_HUB_W = 224;
const MAP_HUB_H = 216;
const MAP_CLUSTER_X = 604;
const MAP_TOP_Y = 48;
const MAP_EVENT_W = 204;
const MAP_EVENT_H = 92;
const MAP_EVENT_STEP_Y = 110;
const MAP_CLUSTER_W = 470;
const MAP_CLUSTER_H = 116;
const MAP_CLUSTER_STEP_Y = 134;
const MAP_GATE_STOP_GAP = 16;
const MAP_HUB_SENT_Y = 64;
const MAP_HUB_IN_BASE_Y = 56;
const MAP_HUB_OUT_BASE_Y = 48;
const MAP_HUB_PORT_STEP_Y = 32;
const MAP_HUB_PORT_PAD = 24;

function mapClusterAppearance(
  row: DecisionMachineRow,
  sel: boolean,
): { stageState: StageState; tone: CanvasTone; wireTone: CanvasWire["tone"] } {
  if (row.isWaiting) return { stageState: "waiting", tone: "waiting", wireTone: "waiting" };
  if (row.isFailed) return { stageState: "failed", tone: "failed", wireTone: "failed" };
  if (row.isActive) return { stageState: "working", tone: sel ? "focus" : "dim", wireTone: sel ? "done" : "muted" };
  if (row.isSkipped || row.track[2] === "ended") return { stageState: "ended", tone: "ghost", wireTone: "muted" };
  return { stageState: "done", tone: sel ? "focus" : "dim", wireTone: sel ? "done" : "muted" };
}

function mapClusterTitle(row: DecisionMachineRow): string {
  switch (row.kind) {
    case "rule_skip": return stageHeading(2, `${row.badge} · ${row.title}`);
    case "notify_dm": return stageHeading(4, `${row.badge} · ${row.title}`);
    case "chat": return stageHeading(3, row.title);
  }
}

type MapBuildCtx = {
  selected: string | null;
  hub: CanvasNode;
  overrides: LayoutOverrides;
  nodes: CanvasNode[];
  wires: CanvasWire[];
};

type MapEventSpec = Pick<
  CanvasNode,
  "y" | "title" | "subtitle" | "detail" | "stageState" | "tone" | "selected" | "eventKey" | "sessionId" | "startId"
> & {
  rowId: string;
  itemKey: string;
  wireX2: number;
  wireY2: number;
  wireKind: CanvasWire["kind"];
  wireTone: CanvasWire["tone"];
  dashed: boolean;
  label?: string;
};

function pushMapEvent(ctx: MapBuildCtx, spec: MapEventSpec): void {
  const baseNode: CanvasNode = {
    id: `map-ev:${spec.rowId}`,
    kind: "map_event",
    x: MAP_LEFT_X,
    y: spec.y,
    w: MAP_EVENT_W,
    h: MAP_EVENT_H,
    title: spec.title,
    subtitle: spec.subtitle,
    detail: spec.detail,
    stageState: spec.stageState,
    tone: spec.tone,
    selected: spec.selected,
    rowId: spec.rowId,
    itemKey: spec.itemKey,
    eventKey: spec.eventKey,
    sessionId: spec.sessionId,
    startId: spec.startId,
  };

  const ev = applyPos(baseNode, ctx.overrides);
  ctx.nodes.push(ev);

  ctx.wires.push({
    id: `mw-in-${spec.rowId}`,
    x1: ev.x + ev.w,
    y1: ev.y + MAP_EVENT_H / 2,
    x2: spec.wireX2,
    // Keep queued gate wires horizontal at the node's dragged Y instead of anchoring to pre-drag leftY.
    y2: spec.wireKind === "gate" ? ev.y + MAP_EVENT_H / 2 : spec.wireY2,
    kind: spec.wireKind,
    tone: spec.wireTone,
    dashed: spec.dashed,
    label: spec.label,
  });
}

function appendMapPending(model: FlowMachineModel, ctx: MapBuildCtx): number {
  let leftY = MAP_TOP_Y;

  for (const p of model.pendingRows) {
    const isDispatching = p.status === "dispatching";
    const isDebouncing = p.status === "debouncing";
    const isQueued = !isDispatching && !isDebouncing;
    const isWaiting = p.track[1] === "waiting";

    pushMapEvent(ctx, {
      rowId: p.id,
      itemKey: p.itemKey,
      eventKey: p.eventKey,
      y: leftY,
      title: sourceLabel(p.source),
      subtitle: p.badge,
      detail: p.title,
      stageState: p.track[1],
      tone: isWaiting ? "waiting" : "focus",
      selected: p.id === ctx.selected,
      wireX2: isQueued ? ctx.hub.x - MAP_GATE_STOP_GAP : ctx.hub.x,
      wireY2: ctx.hub.y + MAP_HUB_SENT_Y,
      wireKind: isQueued ? "gate" : "h",
      wireTone: isWaiting ? "waiting" : "done",
      dashed: isWaiting || isDebouncing,
      label: p.status === "queued" ? "queued" : p.stages[0].connectorLabel,
    });

    leftY += MAP_EVENT_STEP_Y;
  }

  return leftY;
}

function appendMapDecision(row: DecisionMachineRow, idx: number, leftY: number, ctx: MapBuildCtx): void {
  const sel = row.id === ctx.selected;
  const hasLinked = row.linkedEvents.length > 0;
  const inPortY = ctx.hub.y + Math.min(ctx.hub.h - MAP_HUB_PORT_PAD, MAP_HUB_IN_BASE_Y + idx * MAP_HUB_PORT_STEP_Y);
  const outPortY = ctx.hub.y + Math.min(ctx.hub.h - MAP_HUB_PORT_PAD, MAP_HUB_OUT_BASE_Y + idx * MAP_HUB_PORT_STEP_Y);

  pushMapEvent(ctx, {
    rowId: row.id,
    itemKey: row.itemKey,
    sessionId: row.sessionId,
    startId: row.startId,
    y: leftY,
    title: sourceLabel(row.source),
    subtitle: hasLinked ? `${row.eventCount} ev` : "no linked ev",
    detail: row.title,
    stageState: hasLinked ? "done" : "ended",
    tone: sel ? "focus" : "dim",
    selected: sel,
    wireX2: ctx.hub.x,
    wireY2: inPortY,
    wireKind: "h",
    wireTone: sel ? "done" : "muted",
    dashed: !hasLinked,
  });

  const look = mapClusterAppearance(row, sel);

  const cluster = applyPos({
    id: `map-cl:${row.id}`,
    kind: "map_cluster",
    x: MAP_CLUSTER_X,
    y: MAP_TOP_Y + idx * MAP_CLUSTER_STEP_Y,
    w: MAP_CLUSTER_W,
    h: MAP_CLUSTER_H,
    title: mapClusterTitle(row),
    badge: row.badge,
    subtitle: row.workers.length > 0 ? plural(row.workers.length, "pane") : undefined,
    stageState: look.stageState,
    tone: look.tone,
    selected: sel,
    rowId: row.id,
    itemKey: row.itemKey,
    sessionId: row.sessionId,
    startId: row.startId,
    detail: row.detail,
  }, ctx.overrides);

  ctx.nodes.push(cluster);

  ctx.wires.push({
    id: `mw-out-${row.id}`,
    x1: ctx.hub.x + ctx.hub.w,
    y1: outPortY,
    x2: cluster.x,
    y2: cluster.y + cluster.h / 2,
    kind: "h",
    tone: look.wireTone,
    dashed: row.isSkipped,
    label: row.stages[1].connectorLabel,
  });
}

export function buildMapCanvasGraph(
  model: FlowMachineModel,
  selectedRowId: string | null,
  overrides: LayoutOverrides = {},
): CanvasGraph {
  const working = model.counts.active > 0 || model.pendingRows.some((row) => row.track[1] === "working");
  const hubState: StageState = working
    ? "working"
    : model.pendingCount > 0
      ? "waiting"
      : "done";

  const hub = applyPos({
    id: "map:hub",
    kind: "hub",
    x: MAP_HUB_X,
    y: MAP_HUB_Y,
    w: MAP_HUB_W,
    h: MAP_HUB_H,
    title: stageHeading(2, "Flow Rules Hub"),
    stageState: hubState,
    tone: hubState === "waiting" ? "waiting" : "focus",
    hubCounts: {
      pending: model.pendingCount,
      debouncing: model.debouncingCount,
      active: model.counts.active,
      waiting: model.counts.needsInput,
      eventsLoaded: model.eventsLoaded,
    },
  }, overrides);

  const defaultTarget = resolveInitialCanvasTarget(model);
  const defaultRowId = defaultTarget.kind === "item" ? defaultTarget.rowId : null;
  const selected = selectedRowId ?? defaultRowId;
  const ctx: MapBuildCtx = { selected, hub, overrides, nodes: [hub], wires: [] };

  let leftY = appendMapPending(model, ctx);

  model.decisionRows.forEach((row, idx) => {
    appendMapDecision(row, idx, leftY, ctx);
    leftY += MAP_EVENT_STEP_Y;
  });

  return { title: "All-Flow Canvas", nodes: ctx.nodes, wires: ctx.wires };
}
