// All-Flow map graph builder (C4) and initial canvas target resolution (5A).

import { sourceLabel } from "./flow";
import type { DecisionMachineRow, FlowMachineModel, StageState } from "./flow-machine";
import type { CanvasGraph, CanvasNode, CanvasTarget, CanvasTone, CanvasWire } from "./flow-canvas-types";

export function resolveInitialCanvasTarget(model: FlowMachineModel): CanvasTarget {
  const waiting = model.decisionRows.find((r) => r.isWaiting);
  if (waiting) return { kind: "item", itemKey: waiting.itemKey };
  const active = model.decisionRows.find((r) => r.isActive);
  if (active) return { kind: "item", itemKey: active.itemKey };
  if (model.pendingRows.length > 0) return { kind: "item", itemKey: model.pendingRows[0].itemKey };
  if (model.decisionRows.length > 0) return { kind: "item", itemKey: model.decisionRows[0].itemKey };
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

function appendMapDecision(
  row: DecisionMachineRow,
  idx: number,
  leftY: number,
  effectiveSelected: string | null,
  hub: CanvasNode,
  nodes: CanvasNode[],
  wires: CanvasWire[],
): void {
  const sel = row.itemKey === effectiveSelected;
  const ev: CanvasNode = {
    id: `map-ev:${row.id}`, kind: "map_event", x: 18, y: leftY, w: 204, h: 92,
    title: sourceLabel(row.source),
    subtitle: row.linkedEvents.length === 0 ? ">100 ev" : `${row.eventCount} ev`,
    detail: row.title,
    stageState: row.linkedEvents.length === 0 ? "ended" : "done",
    tone: sel ? "focus" : "dim", selected: sel, itemKey: row.itemKey,
  };
  nodes.push(ev);
  wires.push({
    id: `mw-in-${row.id}`, x1: ev.x + ev.w, y1: ev.y + 46,
    x2: hub.x, y2: hub.y + Math.min(hub.h - 24, 56 + idx * 36),
    kind: "h", tone: sel ? "done" : "muted", dashed: row.linkedEvents.length === 0,
  });

  const look = mapClusterAppearance(row, sel);
  const cluster: CanvasNode = {
    id: `map-cl:${row.id}`, kind: "map_cluster", x: 604, y: 48 + idx * 134, w: 470, h: 116,
    title: row.kind === "lead_skip" ? `3. ${row.badge} · ${row.title}` : `4. ${row.title}`,
    badge: row.badge,
    subtitle: row.workers.length > 0 ? `${row.workers.length} pane${row.workers.length === 1 ? "" : "s"}` : undefined,
    stageState: look.stageState, tone: look.tone, selected: sel,
    itemKey: row.itemKey, detail: row.detail, decisionRow: row,
  };
  nodes.push(cluster);
  wires.push({
    id: `mw-out-${row.id}`, x1: hub.x + hub.w, y1: hub.y + Math.min(hub.h - 24, 48 + idx * 40),
    x2: cluster.x, y2: cluster.y + cluster.h / 2, kind: "h",
    tone: look.wireTone, dashed: row.isSkipped, label: row.stages[1].connectorLabel,
  });
}

export function buildMapCanvasGraph(
  model: FlowMachineModel,
  selectedItemKey: string | null,
  leadSessionId: string | null,
): CanvasGraph {
  const hub: CanvasNode = {
    id: "map:hub", kind: "hub", x: 300, y: 196, w: 224, h: 236, title: "2. Flow Lead Hub",
    stageState: model.counts.active > 0 || model.sentCount > 0 ? "working" : "done",
    tone: "focus", sessionId: leadSessionId,
    hubCounts: {
      pending: model.pendingCount, sent: model.sentCount, active: model.counts.active,
      waiting: model.counts.needsInput,
      eventsLoaded: model.decisionRows.reduce((n, r) => n + r.linkedEvents.length, 0),
    },
  };
  const nodes: CanvasNode[] = [hub];
  const wires: CanvasWire[] = [];
  const visiblePending = model.pendingRows.slice(0, 2);
  const visibleDecisions = model.decisionRows.slice(0, 5);
  const effectiveSelected = selectedItemKey ?? visibleDecisions.at(0)?.itemKey ?? visiblePending.at(0)?.itemKey ?? null;

  let leftY = 48;
  visiblePending.forEach((p) => {
    const isQueued = p.kind === "pending";
    const ev: CanvasNode = {
      id: `map-ev:${p.id}`, kind: "map_event", x: 18, y: leftY, w: 204, h: 92,
      title: sourceLabel(p.source), subtitle: p.badge, detail: p.title,
      stageState: p.track[1], tone: isQueued ? "waiting" : "focus",
      selected: p.itemKey === effectiveSelected, itemKey: p.itemKey,
    };
    nodes.push(ev);
    wires.push({
      id: `mw-in-${p.id}`, x1: ev.x + ev.w, y1: ev.y + 46,
      x2: isQueued ? hub.x - 16 : hub.x, y2: isQueued ? ev.y + 46 : hub.y + 64,
      kind: isQueued ? "gate" : "h", tone: isQueued ? "waiting" : "done",
      dashed: isQueued, label: isQueued ? "queued" : "sent",
    });
    leftY += 110;
  });

  visibleDecisions.forEach((row, idx) => {
    appendMapDecision(row, idx, leftY, effectiveSelected, hub, nodes, wires);
    leftY += 110;
  });

  return { title: "All-Flow Canvas", nodes, wires };
}
