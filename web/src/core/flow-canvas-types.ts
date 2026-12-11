// Shared types, viewport math, minimap projection, and local layout persistence for Flow Canvas.

import type { FlowEvent } from "./flow";
import type {
  DecisionMachineRow,
  FlowWorkerSummary,
  PendingMachineRow,
  StageState,
} from "./flow-machine";

export type CanvasTarget = { kind: "item"; itemKey: string } | { kind: "map" };

export type CanvasNodeKind =
  | "event"
  | "queued_next"
  | "lead"
  | "decision"
  | "chat"
  | "worker"
  | "workers_group"
  | "deliver"
  | "candidate"
  | "hub"
  | "map_event"
  | "map_cluster";

export type CanvasTone = "neutral" | "focus" | "waiting" | "failed" | "done" | "ghost" | "dim";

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
  itemKey?: string;
  sessionId?: string | null;
  agentId?: string;
  source?: string;
  sourceUrl?: string | null;
  draftPrUrl?: string | null;
  workspace?: string | null;
  detail?: string;
  events?: FlowEvent[];
  workers?: FlowWorkerSummary[];
  holdingWorkers?: FlowWorkerSummary[];
  decisionRow?: DecisionMachineRow;
  pendingRow?: PendingMachineRow;
  hubCounts?: { pending: number; sent: number; active: number; waiting: number; eventsLoaded: number };
};

export type CanvasWireKind = "h" | "v" | "gate";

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
};

export type CanvasViewport = { x: number; y: number; zoom: number };
export type LayoutOverrides = Record<string, { x: number; y: number }>;
export type MinimapRect = { id: string; x: number; y: number; w: number; h: number; tone: CanvasTone; cue?: "!" | "×" };

const MIN_ZOOM = 0.4;
const MAX_ZOOM = 1.6;
const LAYOUT_PREFIX = "swarm.flow.canvas.layout.v1:";

export function clampZoom(zoom: number): number {
  return Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, Math.round(zoom * 100) / 100));
}

function isPoint(val: unknown): val is { x: number; y: number } {
  if (!val || typeof val !== "object" || !("x" in val) || !("y" in val)) return false;
  return (
    typeof val.x === "number" &&
    Number.isFinite(val.x) &&
    typeof val.y === "number" &&
    Number.isFinite(val.y)
  );
}

export function loadCanvasLayout(key: string): LayoutOverrides {
  try {
    const raw = localStorage.getItem(LAYOUT_PREFIX + key);
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};
    const out: LayoutOverrides = {};
    for (const [id, val] of Object.entries(parsed)) {
      if (isPoint(val)) out[id] = { x: val.x, y: val.y };
    }
    return out;
  } catch {
    return {};
  }
}

export function saveCanvasLayout(key: string, overrides: LayoutOverrides): void {
  try {
    if (Object.keys(overrides).length === 0) localStorage.removeItem(LAYOUT_PREFIX + key);
    else localStorage.setItem(LAYOUT_PREFIX + key, JSON.stringify(overrides));
  } catch {
    // Ignore storage quota or private-mode errors.
  }
}

export function applyPos(node: CanvasNode, overrides: LayoutOverrides): CanvasNode {
  const custom = Object.prototype.hasOwnProperty.call(overrides, node.id) ? overrides[node.id] : undefined;
  return custom ? { ...node, x: custom.x, y: custom.y } : node;
}

export function fitViewport(nodes: readonly CanvasNode[], stageW: number, stageH: number): CanvasViewport {
  if (nodes.length === 0 || stageW <= 0 || stageH <= 0) return { x: 0, y: 0, zoom: 1 };
  const minX = Math.min(...nodes.map((n) => n.x));
  const minY = Math.min(...nodes.map((n) => n.y));
  const maxX = Math.max(...nodes.map((n) => n.x + n.w));
  const maxY = Math.max(...nodes.map((n) => n.y + n.h));
  const pad = 40;
  const contentW = Math.max(1, maxX - minX + pad * 2);
  const contentH = Math.max(1, maxY - minY + pad * 2);
  const zoom = clampZoom(Math.min(1, stageW / contentW, stageH / contentH));
  const x = Math.round((stageW - (maxX - minX) * zoom) / 2 - minX * zoom);
  const y = Math.round((stageH - (maxY - minY) * zoom) / 2 - minY * zoom);
  return { x, y, zoom };
}

export function projectMinimap(
  nodes: readonly CanvasNode[],
  mapW: number,
  mapH: number,
): { rects: MinimapRect[]; bounds: { minX: number; minY: number; scale: number } } {
  if (nodes.length === 0) return { rects: [], bounds: { minX: 0, minY: 0, scale: 1 } };
  const minX = Math.min(0, ...nodes.map((n) => n.x));
  const minY = Math.min(0, ...nodes.map((n) => n.y));
  const maxX = Math.max(1160, ...nodes.map((n) => n.x + n.w));
  const maxY = Math.max(760, ...nodes.map((n) => n.y + n.h));
  const scale = Math.min((mapW - 8) / Math.max(1, maxX - minX), (mapH - 8) / Math.max(1, maxY - minY));
  const rects: MinimapRect[] = nodes.map((n) => ({
    id: n.id,
    x: Math.round(4 + (n.x - minX) * scale),
    y: Math.round(4 + (n.y - minY) * scale),
    w: Math.max(8, Math.round(n.w * scale)),
    h: Math.max(6, Math.round(n.h * scale)),
    tone: n.tone,
    cue: n.tone === "waiting" ? "!" : n.tone === "failed" ? "×" : undefined,
  }));
  return { rects, bounds: { minX, minY, scale } };
}
