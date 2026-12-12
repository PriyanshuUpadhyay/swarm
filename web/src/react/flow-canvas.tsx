import { ChevronRightIcon } from "lucide-react";
import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { Button } from "../components/ui/button";
import type { App } from "../core/app";
import type { FlowSnapshot } from "../core/flow";
import {
  buildGraphForTarget,
  canvasTargetKey,
  centerViewportOnNode,
  clampZoom,
  FIT_MIN_ZOOM,
  fitViewport,
  itemTargetRef,
  loadCanvasLayout,
  projectMinimap,
  resolveCanvasTarget,
  resolveInitialCanvasTarget,
  saveCanvasLayout,
  type CanvasNode,
  type CanvasTarget,
  type CanvasViewport,
  type CanvasWire,
  type ItemTargetRef,
  type LayoutOverrides,
} from "../core/flow-canvas";
import type { FlowMachineModel } from "../core/flow-machine";
import { cn } from "../lib/utils";
import { CanvasNodeCard } from "./flow-canvas-nodes";
import { Banner, FlowPauseButton, FlowViewSwitch, focusRing } from "./flow-rows";

const ZOOM_STEP = 0.15;
const MAP_START_ZOOM = 0.8;

type CanvasTool = "select" | "pan";

const MINIMAP_W = 160;
const MINIMAP_H = 78;

const WIRE_STROKE: Record<CanvasWire["tone"], string> = {
  done: "var(--status-done)",
  waiting: "var(--status-waiting)",
  failed: "var(--status-failed)",
  fg: "var(--foreground)",
  muted: "var(--muted-foreground)",
};

function CanvasWiresSvg({ wires }: { wires: readonly CanvasWire[] }) {
  return (
    <svg className="pointer-events-none absolute top-0 left-0 overflow-visible" width={1} height={1} aria-hidden>
      {wires.map((w) => {
        const stroke = WIRE_STROKE[w.tone];
        const dash = w.dashed ? "5 4" : undefined;
        const mx = (w.x1 + w.x2) / 2;
        const my = (w.y1 + w.y2) / 2;
        const d = w.kind === "v" || w.kind === "gate"
          ? `M ${w.x1} ${w.y1} L ${w.x2} ${w.y2}`
          : `M ${w.x1} ${w.y1} C ${mx} ${w.y1}, ${mx} ${w.y2}, ${w.x2} ${w.y2}`;
        const pw = w.label ? Math.max(44, w.label.length * 7 + 14) : 0;

        return (
          <g key={w.id}>
            <path d={d} fill="none" stroke={stroke} strokeWidth={1.5} strokeDasharray={dash} />

            {w.kind === "v" && (
              <polygon points={`${w.x2},${w.y2} ${w.x2 - 4},${w.y2 - 8} ${w.x2 + 4},${w.y2 - 8}`} fill={stroke} />
            )}
            {w.kind === "h" && (
              <polygon points={`${w.x2},${w.y2} ${w.x2 - 8},${w.y2 - 4} ${w.x2 - 8},${w.y2 + 4}`} fill={stroke} />
            )}
            {w.kind === "gate" && (
              <line x1={w.x2} y1={w.y2 - 8} x2={w.x2} y2={w.y2 + 8} stroke={stroke} strokeWidth={2} />
            )}

            {w.label && (
              <>
                <rect x={mx - pw / 2} y={my - 9} width={pw} height={18} rx={4}
                  fill="var(--background)" stroke="var(--border)" strokeWidth={1} />
                <text x={mx} y={my + 4} textAnchor="middle" className="font-mono"
                  fontSize={11} fill="var(--foreground)">
                  {w.label}
                </text>
              </>
            )}
          </g>
        );
      })}
    </svg>
  );
}

const MINI_CLASS: Record<CanvasNode["tone"], string> = {
  neutral: "border-border bg-surface",
  focus: "border-foreground bg-selected",
  waiting: "border-waiting bg-waiting/20 text-waiting",
  failed: "border-failed bg-failed/20 text-failed",
  done: "border-done bg-done/15",
  ghost: "border-dashed border-menu-border bg-background",
  dim: "border-border bg-background",
};

function CanvasMinimap({ nodes, zoom }: { nodes: readonly CanvasNode[]; zoom: number }) {
  const rects = useMemo(() => projectMinimap(nodes, MINIMAP_W, MINIMAP_H), [nodes]);
  return (
    <div aria-hidden="true"
      className="hidden h-[112px] w-[176px] flex-col gap-1 rounded-xl border border-menu-border bg-popover p-1.5 shadow-2 md:flex">
      <div className="flex items-center justify-between font-mono text-xs text-muted-foreground">
        <span>Minimap</span>
        <span>{Math.round(zoom * 100)}%</span>
      </div>
      <div className="relative flex-1 overflow-hidden rounded-md border border-border bg-background">
        {rects.map((r) => (
          <div key={r.id} style={{ left: r.x, top: r.y, width: r.w, height: r.h }}
            className={cn("absolute flex items-center justify-center rounded-xs border text-[8px] leading-none font-bold", MINI_CLASS[r.tone])}>
            {r.cue}
          </div>
        ))}
      </div>
    </div>
  );
}

function CanvasToolbar({
  tool,
  zoom,
  onTool,
  onZoomStep,
  onFit,
  onAutoLayout,
}: {
  tool: CanvasTool;
  zoom: number;
  onTool: (t: CanvasTool) => void;
  onZoomStep: (delta: number) => void;
  onFit: () => void;
  onAutoLayout: () => void;
}) {
  return (
    <div className="flex max-w-[calc(100vw-2rem)] flex-wrap items-center gap-1 rounded-xl border border-menu-border bg-popover p-1 shadow-2"
      role="group" aria-label="Canvas controls">
      <button type="button" onClick={() => onTool("select")} aria-pressed={tool === "select"}
        className={cn("h-[26px] rounded-md px-2 text-xs font-medium", focusRing, tool === "select" ? "bg-selected text-foreground" : "text-muted-foreground hover:text-foreground")}>
        Select
      </button>
      <button type="button" onClick={() => onTool("pan")} aria-pressed={tool === "pan"}
        className={cn("h-[26px] rounded-md px-2 text-xs font-medium", focusRing, tool === "pan" ? "bg-selected text-foreground" : "text-muted-foreground hover:text-foreground")}>
        Pan
      </button>

      <button type="button" aria-label="Zoom out" onClick={() => onZoomStep(-ZOOM_STEP)}
        className={cn("h-[26px] rounded-md px-2 text-xs text-muted-foreground hover:text-foreground", focusRing)}>−</button>
      <span className="px-1 font-mono text-xs text-muted-foreground tabular-nums">{Math.round(zoom * 100)}%</span>
      <button type="button" aria-label="Zoom in" onClick={() => onZoomStep(ZOOM_STEP)}
        className={cn("h-[26px] rounded-md px-2 text-xs text-muted-foreground hover:text-foreground", focusRing)}>+</button>

      <button type="button" onClick={onFit}
        className={cn("h-[26px] rounded-md px-2 text-xs font-medium text-muted-foreground hover:text-foreground", focusRing)}>
        Fit all
      </button>
      <button type="button" onClick={onAutoLayout}
        className={cn("h-[26px] rounded-md px-2 text-xs font-medium text-muted-foreground hover:text-foreground", focusRing)}>
        Auto-layout
      </button>
    </div>
  );
}

type DragState =
  | { kind: "pan"; startX: number; startY: number; origX: number; origY: number }
  | { kind: "node"; nodeId: string; startX: number; startY: number; origX: number; origY: number };

function CanvasHeader({
  title,
  isMap,
  paused,
  busy,
  onBackToList,
  onSwitchScope,
  onTogglePaused,
}: {
  title: string;
  isMap: boolean;
  paused: boolean;
  busy: boolean;
  onBackToList: () => void;
  onSwitchScope: () => void;
  onTogglePaused: (next: boolean) => Promise<void>;
}) {
  return (
    <header className="flex shrink-0 flex-wrap items-center gap-2 border-b border-border px-4 py-2.5 sm:px-6">
      <div className="flex min-w-0 flex-1 items-center gap-1.5 text-sm font-semibold">
        <button type="button" onClick={onBackToList} className={cn("text-muted-foreground hover:text-foreground", focusRing)}>
          Flow
        </button>
        <ChevronRightIcon aria-hidden className="size-3.5 shrink-0 text-muted-foreground" />
        <span className="min-w-0 truncate text-foreground">{title}</span>
      </div>

      <FlowViewSwitch mode="canvas" onSelect={() => onBackToList()} />

      <Button type="button" size="sm" variant="outline" onClick={onSwitchScope}>
        {isMap ? "Item view" : "All-Flow map"}
      </Button>
      <FlowPauseButton paused={paused} busy={busy} onTogglePaused={onTogglePaused} />
    </header>
  );
}

function CanvasBanners({ paused, readError }: { paused: boolean; readError: boolean }) {
  if (!paused && !readError) return null;

  return (
    <div className="pointer-events-auto absolute top-3 right-4 left-4 z-20 grid gap-2" onPointerDown={(e) => e.stopPropagation()}>
      {readError && (
        <Banner failed>
          Could not refresh Flow. Showing the last read.
        </Banner>
      )}
      {paused && (
        <Banner>
          <strong>Flow is paused.</strong> New queue work is held; active starts and completions can still finish.
        </Banner>
      )}
    </div>
  );
}

function useCanvasDrag(
  stageRef: React.RefObject<HTMLDivElement | null>,
  layoutKey: string,
  tool: CanvasTool,
  viewport: CanvasViewport,
  setViewport: React.Dispatch<React.SetStateAction<CanvasViewport>>,
  overridesRef: React.RefObject<LayoutOverrides>,
  setOverrides: React.Dispatch<React.SetStateAction<LayoutOverrides>>,
) {
  const dragRef = useRef<DragState | null>(null);

  const onStagePointerDown = (e: React.PointerEvent) => {
    if (e.button !== 0) return;
    dragRef.current = { kind: "pan", startX: e.clientX, startY: e.clientY, origX: viewport.x, origY: viewport.y };
    stageRef.current?.setPointerCapture(e.pointerId);
  };

  const onStagePointerMove = (e: React.PointerEvent) => {
    const drag = dragRef.current;
    if (!drag) return;

    if (drag.kind === "pan") {
      setViewport((v) => ({ ...v, x: drag.origX + (e.clientX - drag.startX), y: drag.origY + (e.clientY - drag.startY) }));
      return;
    }

    const nextPos = {
      x: Math.round(drag.origX + (e.clientX - drag.startX) / viewport.zoom),
      y: Math.round(drag.origY + (e.clientY - drag.startY) / viewport.zoom),
    };
    const nextOverrides = { ...overridesRef.current, [drag.nodeId]: nextPos };
    overridesRef.current = nextOverrides;
    setOverrides(nextOverrides);
  };

  const finishDrag = (e: React.PointerEvent) => {
    const drag = dragRef.current;
    if (!drag) return;
    dragRef.current = null;
    if (drag.kind === "node") saveCanvasLayout(layoutKey, overridesRef.current);
    if (stageRef.current?.hasPointerCapture(e.pointerId)) stageRef.current.releasePointerCapture(e.pointerId);
  };

  const startNodeDrag = (node: CanvasNode, e: React.PointerEvent) => {
    if (e.button !== 0 || tool === "pan") return;
    e.stopPropagation();
    dragRef.current = { kind: "node", nodeId: node.id, startX: e.clientX, startY: e.clientY, origX: node.x, origY: node.y };
    stageRef.current?.setPointerCapture(e.pointerId);
  };

  return { onStagePointerDown, onStagePointerMove, finishDrag, startNodeDrag };
}

function MissingItemOverlay({ onMap, onList }: { onMap: () => void; onList: () => void }) {
  return (
    <div role="status" aria-live="polite" className="absolute inset-0 z-10 flex items-center justify-center p-6" onPointerDown={(e) => e.stopPropagation()}>
      <div className="flex max-w-md flex-col gap-3 rounded-xl border border-border bg-surface p-5 text-sm shadow-2">
        <p className="font-semibold text-foreground">This Flow item is no longer active.</p>
        <p className="text-xs text-muted-foreground">It may have moved to pre-Lead exits or aged out of the recent list.</p>
        <div className="flex flex-wrap gap-2">
          <Button type="button" size="sm" variant="outline" onClick={onMap}>All-Flow map</Button>
          <Button type="button" size="sm" variant="outline" onClick={onList}>Back to List</Button>
        </div>
      </div>
    </div>
  );
}

function initialSelectedMapRow(target: CanvasTarget): ItemTargetRef | null {
  return target.kind === "map" ? (target.selected ?? null) : null;
}

function mapNodeTargetRef(node: CanvasNode): ItemTargetRef | null {
  if (!node.rowId || !node.itemKey) return null;
  return itemTargetRef({ rowId: node.rowId, itemKey: node.itemKey, eventKey: node.eventKey, handoffUnixSecs: node.handoffUnixSecs });
}

function resolveMapSelection(selected: ItemTargetRef | null, model: FlowMachineModel): ItemTargetRef | null {
  if (!selected) return null;
  const resolved = resolveCanvasTarget({ kind: "item", ...selected }, model);
  return resolved.kind === "item" ? itemTargetRef(resolved) : selected;
}

function isNodeOutsideStage(node: CanvasNode, viewport: CanvasViewport, stageW: number, stageH: number): boolean {
  const left = viewport.x + node.x * viewport.zoom;
  const top = viewport.y + node.y * viewport.zoom;
  const right = left + node.w * viewport.zoom;
  const bottom = top + node.h * viewport.zoom;
  return right < 0 || left > stageW || bottom < 0 || top > stageH;
}

function nextScopeTarget(
  target: CanvasTarget,
  selectedMapRow: ItemTargetRef | null,
  model: FlowMachineModel,
): CanvasTarget {
  if (target.kind !== "map") return { kind: "map", selected: itemTargetRef(target) };
  if (selectedMapRow) return { kind: "item", ...selectedMapRow };
  return resolveInitialCanvasTarget(model);
}

function useSyncedMapSelection(target: CanvasTarget, model: FlowMachineModel) {
  const [selectedMapRow, setSelectedMapRow] = useState(() => initialSelectedMapRow(target));
  // Keep map selection aligned and persisted when a pending row transitions to sent or a decision row while the map stays open.
  const activeMapRow = useMemo(() => resolveMapSelection(selectedMapRow, model), [selectedMapRow, model]);
  useEffect(() => {
    if (selectedMapRow && activeMapRow && selectedMapRow.rowId !== activeMapRow.rowId) {
      setSelectedMapRow(activeMapRow);
    }
  }, [selectedMapRow, activeMapRow]);
  return { activeMapRow, setSelectedMapRow };
}

export function FlowCanvas({
  app, snapshot, model, target, readError, busy, onTarget, onBackToList, onTogglePaused,
}: {
  app: App;
  snapshot: FlowSnapshot;
  model: FlowMachineModel;
  target: CanvasTarget;
  readError: boolean;
  busy: boolean;
  onTarget: (next: CanvasTarget) => void;
  onBackToList: () => void;
  onTogglePaused: (paused: boolean) => Promise<void>;
}) {
  const reconnecting = useSyncExternalStore(app.subscribe, () => app.state.reconnecting);
  const stageRef = useRef<HTMLDivElement>(null);
  const layoutKey = canvasTargetKey(target);

  const [tool, setTool] = useState<CanvasTool>(target.kind === "map" ? "pan" : "select");
  const [overrides, setOverrides] = useState<LayoutOverrides>(() => loadCanvasLayout(layoutKey));
  const overridesRef = useRef<LayoutOverrides>(overrides);
  const [viewport, setViewport] = useState<CanvasViewport>({ x: 0, y: 0, zoom: target.kind === "map" ? MAP_START_ZOOM : 1 });
  const [focusedId, setFocusedId] = useState<string | null>(null);
  const { activeMapRow, setSelectedMapRow } = useSyncedMapSelection(target, model);

  const graph = useMemo(
    () => buildGraphForTarget(target, model, activeMapRow?.rowId ?? null, snapshot.lead_session_id, overrides),
    [target, model, activeMapRow, snapshot.lead_session_id, overrides],
  );

  const initialNodesRef = useRef(graph.nodes);
  useEffect(() => {
    const el = stageRef.current;
    if (el) setViewport(fitViewport(initialNodesRef.current, el.clientWidth, el.clientHeight));
  }, []);

  const fitNodes = (nodes: readonly CanvasNode[]) => {
    const el = stageRef.current;
    if (el) setViewport(fitViewport(nodes, el.clientWidth, el.clientHeight));
  };

  const drag = useCanvasDrag(stageRef, layoutKey, tool, viewport, setViewport, overridesRef, setOverrides);
  const zoomStep = (delta: number) => setViewport((v) => ({ ...v, zoom: clampZoom(v.zoom + delta, FIT_MIN_ZOOM) }));

  const resetLayout = () => {
    overridesRef.current = {};
    setOverrides({});
    saveCanvasLayout(layoutKey, {});
    fitNodes(buildGraphForTarget(target, model, activeMapRow?.rowId ?? null, snapshot.lead_session_id, {}).nodes);
  };

  const jumpToWaiting = (workerId: string) => {
    const hit = graph.nodes.find((n) => n.agentId === workerId);
    if (!hit) return;
    setFocusedId(hit.id);
    const el = stageRef.current;
    if (el) setViewport((v) => centerViewportOnNode(hit, el.clientWidth, el.clientHeight, v));
  };

  return (
    <main className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden" data-testid="flow-canvas">
      <CanvasHeader title={graph.title} isMap={target.kind === "map"} paused={snapshot.paused} busy={busy}
        onBackToList={onBackToList} onSwitchScope={() => onTarget(nextScopeTarget(target, activeMapRow, model))}
        onTogglePaused={onTogglePaused} />

      <div className="relative min-h-0 flex-1 overflow-hidden">
        <div ref={stageRef} onPointerDown={drag.onStagePointerDown} onPointerMove={drag.onStagePointerMove}
          onPointerUp={drag.finishDrag} onPointerCancel={drag.finishDrag}
          onScroll={(e) => {
            // Prevent native focus-scrolling from shifting nodes out of sync with viewport coordinates.
            e.currentTarget.scrollLeft = 0;
            e.currentTarget.scrollTop = 0;
          }}
          style={{ backgroundImage: "radial-gradient(var(--border) 1px, transparent 1px)", backgroundSize: "28px 28px" }}
          className={cn("relative h-full w-full touch-none overflow-hidden bg-background", tool === "pan" ? "cursor-grab active:cursor-grabbing" : "cursor-default")}>
          {graph.missing ? (
            <MissingItemOverlay onMap={() => onTarget({ kind: "map" })} onList={onBackToList} />
          ) : (
            <div style={{ transform: `translate(${viewport.x}px, ${viewport.y}px) scale(${viewport.zoom})`, transformOrigin: "0 0" }} className="absolute top-0 left-0">
              <CanvasWiresSvg wires={graph.wires} />
              {graph.nodes.map((node) => (
                <CanvasNodeCard key={node.id} app={app} node={node} now={snapshot.now_unix_secs} offline={reconnecting}
                  panMode={tool === "pan"} isFocused={focusedId === node.id}
                  onFocus={() => {
                    setFocusedId(node.id);
                    const ref = target.kind === "map" ? mapNodeTargetRef(node) : null;
                    if (ref) setSelectedMapRow(ref);
                    const el = stageRef.current;
                    if (el && isNodeOutsideStage(node, viewport, el.clientWidth, el.clientHeight)) {
                      setViewport((v) => centerViewportOnNode(node, el.clientWidth, el.clientHeight, v));
                    }
                  }}
                  onStartDrag={(e) => drag.startNodeDrag(node, e)} onOpenChat={(id) => app.navigation.openChat(id)}
                  onSelectTarget={onTarget} onJumpToWaiting={jumpToWaiting} />
              ))}
            </div>
          )}
        </div>

        <CanvasBanners paused={snapshot.paused} readError={readError} />

        <div className="pointer-events-auto absolute bottom-4 left-4 z-20" onPointerDown={(e) => e.stopPropagation()}>
          <CanvasToolbar tool={tool} zoom={viewport.zoom} onTool={setTool} onZoomStep={zoomStep}
            onFit={() => fitNodes(graph.nodes)} onAutoLayout={resetLayout} />
        </div>
        <div className="pointer-events-auto absolute right-4 bottom-4 z-20" onPointerDown={(e) => e.stopPropagation()}>
          <CanvasMinimap nodes={graph.nodes} zoom={viewport.zoom} />
        </div>
      </div>
    </main>
  );
}
