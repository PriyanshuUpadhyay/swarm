// Shared types, target resolution, viewport math, minimap projection, and local layout persistence for Flow Canvas.

import { readStore, writeStore } from "./app-types";
import type { FlowEvent } from "./flow";
import type {
  DecisionMachineRow,
  FlowMachineModel,
  FlowWorkerSummary,
  PendingMachineRow,
  StageState,
} from "./flow-machine";

export type ItemTargetRef = {
  rowId: string;
  itemKey: string;
  eventKey?: string;
  sessionId?: string | null;
  startId?: string;
};

export function itemTargetRef(src: ItemTargetRef): ItemTargetRef {
  return {
    rowId: src.rowId,
    itemKey: src.itemKey,
    eventKey: src.eventKey,
    sessionId: src.sessionId,
    startId: src.startId,
  };
}

export function pendingTarget(row: PendingMachineRow): Extract<CanvasTarget, { kind: "item" }> {
  return {
    kind: "item",
    ...itemTargetRef({
      rowId: row.id,
      itemKey: row.itemKey,
      eventKey: row.eventKey,
    }),
  };
}

export function decisionTarget(
  row: Pick<DecisionMachineRow, "id" | "itemKey" | "sessionId" | "startId">,
): Extract<CanvasTarget, { kind: "item" }> {
  return { kind: "item", rowId: row.id, itemKey: row.itemKey, sessionId: row.sessionId, startId: row.startId };
}

export type CanvasTarget =
  | ({ kind: "item" } & ItemTargetRef)
  | { kind: "map"; selected?: ItemTargetRef | null };

type CanvasNodeKind =
  | "event"
  | "queued_next"
  | "rules"
  | "chat"
  | "worker"
  | "workers_group"
  | "deliver"
  | "hub"
  | "map_event"
  | "map_cluster";

export type CanvasTone = "neutral" | "focus" | "waiting" | "failed" | "done" | "ghost" | "dim";

type CanvasPoint = { x: number; y: number };

export type CanvasNode = {
  id: string;
  kind: CanvasNodeKind;
  x: number;
  y: number;
  w: number;
  h: number;
  title: string;
  subtitle?: string;
  badge?: string;
  stageState: StageState;
  tone: CanvasTone;
  selected?: boolean;
  rowId?: string;
  itemKey?: string;
  eventKey?: string;
  sessionId?: string | null;
  startId?: string;
  agentId?: string;
  sourceUrl?: string | null;
  draftPrUrl?: string | null;
  workspace?: string | null;
  detail?: string;
  events?: FlowEvent[];
  workers?: FlowWorkerSummary[];
  holdingWorkers?: FlowWorkerSummary[];
  pendingRow?: PendingMachineRow;
  hubCounts?: { pending: number; debouncing: number | null; active: number; waiting: number; eventsLoaded: number };
};

type CanvasWireKind = "h" | "v" | "gate";

export type CanvasWire = {
  id: string;
  x1: number;
  y1: number;
  x2: number;
  y2: number;
  kind: CanvasWireKind;
  tone: "done" | "waiting" | "failed" | "fg" | "muted";
  dashed: boolean;
  label?: string;
};

export type CanvasGraph = {
  title: string;
  nodes: CanvasNode[];
  wires: CanvasWire[];
  missing?: boolean;
};

export type CanvasViewport = { x: number; y: number; zoom: number };
export type LayoutOverrides = Record<string, CanvasPoint | undefined>;
type MinimapRect = { id: string; x: number; y: number; w: number; h: number; tone: CanvasTone; cue?: "!" | "×" };

export const FIT_MIN_ZOOM = 0.01;
const MIN_ZOOM = 0.4;
const MAX_ZOOM = 1.6;

export function canvasTargetKey(target: CanvasTarget): string {
  return target.kind === "map" ? "map" : `item:${target.rowId}`;
}

const FIT_PADDING = 40;
const MINIMAP_PAD = 4;
const MINIMAP_MIN_W = 8;
const MINIMAP_MIN_H = 6;
const MINIMAP_FLOOR_W = 1160;
const MINIMAP_FLOOR_H = 760;
const LAYOUT_PREFIX = "swarm.flow.canvas.layout.v2:";

export function resolveInitialCanvasTarget(model: FlowMachineModel): CanvasTarget {
  // decisionRows is already sorted waiting -> active -> failed -> rest by buildFlowMachine.
  const topDecision = model.decisionRows.at(0);
  if (topDecision && (topDecision.isWaiting || topDecision.isActive)) return decisionTarget(topDecision);

  const topPending = model.pendingRows.at(0);
  if (topPending) return pendingTarget(topPending);

  if (topDecision) return decisionTarget(topDecision);
  return { kind: "map" };
}

export function clampZoom(zoom: number, minZoom = MIN_ZOOM): number {
  return Math.min(MAX_ZOOM, Math.max(minZoom, Math.round(zoom * 100) / 100));
}

function isPoint(val: unknown): val is CanvasPoint {
  if (!val || typeof val !== "object" || !("x" in val) || !("y" in val)) return false;
  return (
    typeof val.x === "number" &&
    Number.isFinite(val.x) &&
    typeof val.y === "number" &&
    Number.isFinite(val.y)
  );
}

const UNSAFE_KEYS = new Set(["__proto__", "constructor", "prototype"]);

export function loadCanvasLayout(key: string): LayoutOverrides {
  const raw = readStore(LAYOUT_PREFIX + key);
  if (!raw) return {};

  try {
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};

    const out: LayoutOverrides = {};
    for (const [id, val] of Object.entries(parsed)) {
      if (!UNSAFE_KEYS.has(id) && isPoint(val)) out[id] = { x: val.x, y: val.y };
    }
    return out;
  } catch {
    return {};
  }
}

export function saveCanvasLayout(key: string, overrides: LayoutOverrides): void {
  const serialized = Object.keys(overrides).length === 0 ? "" : JSON.stringify(overrides);
  writeStore(LAYOUT_PREFIX + key, serialized);
}

export function applyPos(node: CanvasNode, overrides: LayoutOverrides): CanvasNode {
  const custom = overrides[node.id];
  return custom ? { ...node, x: custom.x, y: custom.y } : node;
}

export function fitViewport(nodes: readonly CanvasNode[], stageW: number, stageH: number): CanvasViewport {
  if (nodes.length === 0 || stageW <= 0 || stageH <= 0) return { x: 0, y: 0, zoom: 1 };

  const minX = Math.min(...nodes.map((n) => n.x));
  const minY = Math.min(...nodes.map((n) => n.y));
  const maxX = Math.max(...nodes.map((n) => n.x + n.w));
  const maxY = Math.max(...nodes.map((n) => n.y + n.h));

  // FIT_PADDING keeps both denominators strictly positive; floor at FIT_MIN_ZOOM so tall maps never clip.
  const contentW = maxX - minX + FIT_PADDING * 2;
  const contentH = maxY - minY + FIT_PADDING * 2;
  const rawZoom = Math.min(1, stageW / contentW, stageH / contentH);
  const zoom = Math.max(FIT_MIN_ZOOM, Math.floor(rawZoom * 1000) / 1000);
  const x = Math.round((stageW - (maxX - minX) * zoom) / 2 - minX * zoom);
  const y = Math.round((stageH - (maxY - minY) * zoom) / 2 - minY * zoom);

  return { x, y, zoom };
}

export function centerViewportOnNode(
  node: Pick<CanvasNode, "x" | "y" | "w" | "h">,
  stageW: number,
  stageH: number,
  viewport: CanvasViewport,
): CanvasViewport {
  return {
    ...viewport,
    x: Math.round(stageW / 2 - (node.x + node.w / 2) * viewport.zoom),
    y: Math.round(stageH / 2 - (node.y + node.h / 2) * viewport.zoom),
  };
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

export function projectMinimap(
  nodes: readonly CanvasNode[],
  mapW: number,
  mapH: number,
): MinimapRect[] {
  const minX = Math.min(0, ...nodes.map((n) => n.x));
  const minY = Math.min(0, ...nodes.map((n) => n.y));
  const maxX = Math.max(MINIMAP_FLOOR_W, ...nodes.map((n) => n.x + n.w));
  const maxY = Math.max(MINIMAP_FLOOR_H, ...nodes.map((n) => n.y + n.h));

  // MINIMAP_FLOOR_W / MINIMAP_FLOOR_H keep both spans positive even when nodes is empty.
  const scale = Math.min(
    (mapW - MINIMAP_PAD * 2) / (maxX - minX),
    (mapH - MINIMAP_PAD * 2) / (maxY - minY),
  );

  return nodes.map((n) => ({
    id: n.id,
    x: Math.round(MINIMAP_PAD + (n.x - minX) * scale),
    y: Math.round(MINIMAP_PAD + (n.y - minY) * scale),
    w: Math.max(MINIMAP_MIN_W, Math.round(n.w * scale)),
    h: Math.max(MINIMAP_MIN_H, Math.round(n.h * scale)),
    tone: n.tone,
    cue: n.tone === "waiting" ? "!" : n.tone === "failed" ? "×" : undefined,
  }));
}
