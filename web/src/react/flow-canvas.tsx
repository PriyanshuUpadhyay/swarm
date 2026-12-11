import { ChevronRightIcon } from "lucide-react";
import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { Button } from "../components/ui/button";
import type { App } from "../core/app";
import type { FlowSnapshot } from "../core/flow";
import {
  buildItemCanvasGraph,
  buildMapCanvasGraph,
  clampZoom,
  fitViewport,
  loadCanvasLayout,
  projectMinimap,
  resolveInitialCanvasTarget,
  saveCanvasLayout,
  type CanvasNode,
  type CanvasTarget,
  type CanvasViewport,
  type CanvasWire,
  type LayoutOverrides,
} from "../core/flow-canvas";
import type { FlowMachineModel } from "../core/flow-machine";
import { cn } from "../lib/utils";
import { CanvasNodeCard } from "./flow-canvas-nodes";
import { Banner, focusRing } from "./flow-rows";
import { Offline } from "./status";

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
                <text x={mx} y={my + 4} textAnchor="middle" fontFamily="JetBrains Mono, monospace"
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
  const { rects } = useMemo(() => projectMinimap(nodes, 160, 78), [nodes]);
  return (
    <div className="hidden h-[112px] w-[176px] flex-col gap-1 rounded-[10px] border border-menu-border bg-popover p-1.5 shadow-2 md:flex"
      aria-label="Canvas minimap">
      <div className="flex items-center justify-between font-mono text-[11px] text-muted-foreground">
        <span>Minimap</span>
        <span>{Math.round(zoom * 100)}%</span>
      </div>
      <div className="relative flex-1 overflow-hidden rounded-md border border-border bg-background">
        {rects.map((r) => (
          <div key={r.id} style={{ left: r.x, top: r.y, width: r.w, height: r.h }}
            className={cn("absolute flex items-center justify-center rounded-[2px] border text-[8px] leading-none font-bold", MINI_CLASS[r.tone])}>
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
  tool: "select" | "pan";
  zoom: number;
  onTool: (t: "select" | "pan") => void;
  onZoomStep: (delta: number) => void;
  onFit: () => void;
  onAutoLayout: () => void;
}) {
  return (
    <div className="flex items-center gap-1 rounded-[10px] border border-menu-border bg-popover p-1 shadow-2"
      role="toolbar" aria-label="Canvas controls">
      <button type="button" onClick={() => onTool("select")} aria-pressed={tool === "select"}
        className={cn("h-[26px] rounded-md px-2 text-xs font-medium", focusRing, tool === "select" ? "bg-selected text-foreground" : "text-muted-foreground hover:text-foreground")}>
        Select
      </button>
      <button type="button" onClick={() => onTool("pan")} aria-pressed={tool === "pan"}
        className={cn("h-[26px] rounded-md px-2 text-xs font-medium", focusRing, tool === "pan" ? "bg-selected text-foreground" : "text-muted-foreground hover:text-foreground")}>
        Pan
      </button>
      <button type="button" aria-label="Zoom out" onClick={() => onZoomStep(-0.15)}
        className={cn("h-[26px] rounded-md px-2 text-xs text-muted-foreground hover:text-foreground", focusRing)}>−</button>
      <span className="px-1 font-mono text-[11px] text-muted-foreground tabular-nums">{Math.round(zoom * 100)}%</span>
      <button type="button" aria-label="Zoom in" onClick={() => onZoomStep(0.15)}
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
  onTogglePaused: () => void;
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
      <div className="flex items-center gap-0.5 rounded-lg border border-border bg-surface p-0.5" role="group" aria-label="Flow view mode">
        <button type="button" onClick={onBackToList}
          className={cn("h-6 rounded-md px-2 text-xs font-medium text-muted-foreground hover:text-foreground", focusRing)}>
          List
        </button>
        <span className="flex h-6 items-center rounded-md bg-selected px-2 text-xs font-medium text-foreground">Canvas</span>
      </div>
      <Button type="button" size="sm" variant="outline" onClick={onSwitchScope}>
        {isMap ? "Item view" : "All-Flow map"}
      </Button>
      <Button type="button" size="sm" variant="outline" disabled={busy}
        className={paused ? undefined : "text-failed hover:text-failed"} onClick={onTogglePaused}>
        {paused ? "Resume Flow" : "Pause Flow"}
      </Button>
    </header>
  );
}

function CanvasBanners({ paused, reconnecting, lastStreamUpdate }: { paused: boolean; reconnecting: boolean; lastStreamUpdate: number | null }) {
  if (!paused && !reconnecting) return null;
  const lastSync = lastStreamUpdate
    ? new Date(lastStreamUpdate).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" })
    : null;
  return (
    <div className="pointer-events-auto absolute top-3 right-4 left-4 z-20 grid gap-2" onPointerDown={(e) => e.stopPropagation()}>
      {paused && (
        <Banner>
          <strong>Flow is paused.</strong> New queue work is held; active starts and completions can still finish.
        </Banner>
      )}
      {reconnecting && (
        <Banner failed>
          <strong>Reconnecting… Live updates have stopped.</strong>{lastSync ? ` Last synced ${lastSync}.` : ""} Local drafts are kept.
        </Banner>
      )}
    </div>
  );
}

function useCanvasDrag(
  stageRef: React.RefObject<HTMLDivElement | null>,
  layoutKey: string,
  tool: "select" | "pan",
  viewport: CanvasViewport,
  setViewport: React.Dispatch<React.SetStateAction<CanvasViewport>>,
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
    setOverrides((prev) => {
      const next = { ...prev, [drag.nodeId]: nextPos };
      saveCanvasLayout(layoutKey, next);
      return next;
    });
  };

  const onStagePointerUp = (e: React.PointerEvent) => {
    if (!dragRef.current) return;
    dragRef.current = null;
    stageRef.current?.releasePointerCapture(e.pointerId);
  };

  const startNodeDrag = (node: CanvasNode, e: React.PointerEvent) => {
    if (e.button !== 0 || tool === "pan") return;
    e.stopPropagation();
    dragRef.current = { kind: "node", nodeId: node.id, startX: e.clientX, startY: e.clientY, origX: node.x, origY: node.y };
    stageRef.current?.setPointerCapture(e.pointerId);
  };

  return { onStagePointerDown, onStagePointerMove, onStagePointerUp, startNodeDrag };
}

export function FlowCanvas({
  app, snapshot, model, target, busy, onTarget, onBackToList, onTogglePaused,
}: {
  app: App;
  snapshot: FlowSnapshot;
  model: FlowMachineModel;
  target: CanvasTarget;
  busy: boolean;
  onTarget: (next: CanvasTarget) => void;
  onBackToList: () => void;
  onTogglePaused: (paused: boolean) => Promise<void>;
}) {
  const reconnecting = useSyncExternalStore(app.subscribe, () => app.state.reconnecting);
  const lastStreamUpdate = useSyncExternalStore(app.subscribe, () => app.state.lastStreamUpdate);
  const stageRef = useRef<HTMLDivElement>(null);
  const layoutKey = target.kind === "map" ? "map" : `item:${target.itemKey}`;

  const [tool, setTool] = useState<"select" | "pan">(target.kind === "map" ? "pan" : "select");
  const [overrides, setOverrides] = useState<LayoutOverrides>(() => loadCanvasLayout(layoutKey));
  const [viewport, setViewport] = useState<CanvasViewport>({ x: 0, y: 0, zoom: target.kind === "map" ? 0.8 : 1 });
  const [focusedId, setFocusedId] = useState<string | null>(null);
  const [selectedMapKey, setSelectedMapKey] = useState<string | null>(null);

  useEffect(() => {
    setOverrides(loadCanvasLayout(layoutKey));
    setTool(target.kind === "map" ? "pan" : "select");
    setFocusedId(null);
  }, [layoutKey, target.kind]);

  const graph = useMemo(() => (
    target.kind === "map"
      ? buildMapCanvasGraph(model, selectedMapKey, snapshot.lead_session_id)
      : buildItemCanvasGraph(target.itemKey, model, snapshot.lead_session_id, overrides)
  ), [target, model, selectedMapKey, snapshot.lead_session_id, overrides]);

  const runFit = () => {
    const el = stageRef.current;
    if (el) setViewport(fitViewport(graph.nodes, el.clientWidth, el.clientHeight));
  };
  useEffect(() => {
    const el = stageRef.current;
    if (el) setViewport(fitViewport(graph.nodes, el.clientWidth, el.clientHeight));
  }, [layoutKey]);

  const drag = useCanvasDrag(stageRef, layoutKey, tool, viewport, setViewport, setOverrides);
  const zoomStep = (delta: number) => setViewport((v) => ({ ...v, zoom: clampZoom(v.zoom + delta) }));
  const resetLayout = () => { setOverrides({}); saveCanvasLayout(layoutKey, {}); runFit(); };

  return (
    <main className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden" data-testid="flow-canvas">
      <CanvasHeader title={graph.title} isMap={target.kind === "map"} paused={snapshot.paused} busy={busy}
        onBackToList={onBackToList}
        onSwitchScope={() => onTarget(target.kind === "map" ? resolveInitialCanvasTarget(model) : { kind: "map" })}
        onTogglePaused={() => { void onTogglePaused(!snapshot.paused); }} />
      <div ref={stageRef} onPointerDown={drag.onStagePointerDown} onPointerMove={drag.onStagePointerMove} onPointerUp={drag.onStagePointerUp}
        style={{ backgroundImage: "radial-gradient(var(--border) 1px, transparent 1px)", backgroundSize: "28px 28px" }}
        className={cn("relative min-h-0 flex-1 overflow-hidden bg-background", tool === "pan" ? "cursor-grab active:cursor-grabbing" : "cursor-default")}>
        <CanvasBanners paused={snapshot.paused} reconnecting={reconnecting} lastStreamUpdate={lastStreamUpdate} />
        <Offline.Provider value={reconnecting}>
          <div style={{ transform: `translate(${viewport.x}px, ${viewport.y}px) scale(${viewport.zoom})`, transformOrigin: "0 0" }} className="absolute top-0 left-0">
            <CanvasWiresSvg wires={graph.wires} />
            {graph.nodes.map((node) => (
              <CanvasNodeCard key={node.id} app={app} node={node} now={snapshot.now_unix_secs} offline={reconnecting}
                isFocused={focusedId === node.id}
                onFocus={() => { setFocusedId(node.id); if (target.kind === "map" && node.itemKey) setSelectedMapKey(node.itemKey); }}
                onStartDrag={(e) => drag.startNodeDrag(node, e)}
                onOpenChat={(id) => app.navigation.openChat(id)}
                onSelectTarget={onTarget}
                onJumpToWaiting={(workerId) => { const hit = graph.nodes.find((n) => n.agentId === workerId); if (hit) setFocusedId(hit.id); }} />
            ))}
          </div>
        </Offline.Provider>
        <div className="pointer-events-auto absolute bottom-4 left-4 z-20" onPointerDown={(e) => e.stopPropagation()}>
          <CanvasToolbar tool={tool} zoom={viewport.zoom} onTool={setTool} onZoomStep={zoomStep} onFit={runFit} onAutoLayout={resetLayout} />
        </div>
        <div className="pointer-events-auto absolute right-4 bottom-4 z-20" onPointerDown={(e) => e.stopPropagation()}>
          <CanvasMinimap nodes={graph.nodes} zoom={viewport.zoom} />
        </div>
      </div>
    </main>
  );
}
