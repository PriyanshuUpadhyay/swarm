import { ExternalLinkIcon } from "lucide-react";
import { memo, useState } from "react";
import { Button } from "../components/ui/button";
import { formatAge } from "../core/age";
import type { App } from "../core/app";
import { safeUrl } from "../core/changes";
import { plural } from "../core/count";
import { eventStatusMeta } from "../core/flow";
import type { CanvasNode, CanvasTarget, CanvasTone } from "../core/flow-canvas";
import type { FlowWorkerSummary } from "../core/flow-machine";
import type { PaneStatus } from "../core/panes";
import { cn } from "../lib/utils";
import { CutLine } from "./cut-line";
import { LiveSessionBody } from "./flow-canvas-live";
import { focusRing } from "./flow-rows";
import { StageMark } from "./flow-state-machine";
import { StatusGlyph } from "./status";

const WORKERS_CUT = 5;
const EVENT_PREVIEW_LIMIT = 3;

const WORKER_ROW_TONE: Record<PaneStatus, { row: string; label: string }> = {
  error: { row: "border-failed/40 bg-failed/10", label: "text-failed" },
  blocked: { row: "border-waiting/40 bg-waiting/10", label: "text-waiting" },
  working: { row: "border-border bg-background", label: "text-muted-foreground" },
  done: { row: "border-border bg-background", label: "text-muted-foreground" },
  ended: { row: "border-border bg-background", label: "text-muted-foreground" },
};

function WorkersGroupBody({
  workers,
  onJumpToWaiting,
}: {
  workers: readonly FlowWorkerSummary[];
  onJumpToWaiting?: (workerId: string) => void;
}) {
  const [showAll, setShowAll] = useState(false);
  const shown = showAll ? workers : workers.slice(0, WORKERS_CUT);
  const hidden = workers.length - shown.length;
  const waitingWorker = workers.find((w) => w.status === "blocked");

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-1.5" onPointerDown={(e) => e.stopPropagation()}>
      <div className="flex flex-wrap items-center gap-1 text-xs">
        <span className="rounded-full bg-selected px-1.5 py-0.5 text-failed">{workers.filter((w) => w.status === "error").length} failed</span>
        <span className="rounded-full bg-selected px-1.5 py-0.5 text-waiting">{workers.filter((w) => w.status === "blocked").length} waiting</span>
        <span className="rounded-full bg-selected px-1.5 py-0.5 text-muted-foreground">{workers.filter((w) => w.status === "working").length} working</span>

        {waitingWorker && onJumpToWaiting && (
          <button type="button" onClick={(e) => {
            e.stopPropagation();
            onJumpToWaiting(waitingWorker.id);
          }}
          className={cn("ml-auto rounded border border-waiting/50 px-1.5 py-0.5 text-waiting hover:bg-hover", focusRing)}>
            Jump to wait
          </button>
        )}
      </div>

      <div className="flex min-h-0 flex-1 flex-col gap-1 overflow-y-auto overscroll-contain" onWheel={(e) => e.stopPropagation()}>
        {shown.map((w) => {
          const style = WORKER_ROW_TONE[w.status];
          return (
            <div key={w.id} className={cn("flex items-center gap-2 rounded-md border px-2 py-1 text-xs", style.row)}>
              <StatusGlyph status={w.status} label={w.status} />
              <span className="min-w-0 flex-1 truncate font-mono text-foreground">{w.id}</span>
              <span className={cn("shrink-0 font-mono", style.label)}>{w.status}</span>
            </div>
          );
        })}
        {hidden > 0 && <CutLine count={`${hidden} more`} show={() => setShowAll(true)} />}
      </div>
    </div>
  );
}

function EventNodeBody({ node, now }: { node: CanvasNode; now: number }) {
  const [showAll, setShowAll] = useState(false);
  const sourceHref = safeUrl(node.sourceUrl ?? undefined);
  const allEvents = node.events ?? [];
  const events = showAll ? allEvents : allEvents.slice(-EVENT_PREVIEW_LIMIT);
  const hidden = allEvents.length - events.length;

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-1.5 text-xs">
      <p className="line-clamp-2 font-medium text-foreground">{node.detail}</p>
      {events.length > 0 && (
        <div className="flex min-h-0 flex-1 flex-col gap-1 overflow-y-auto overscroll-contain" onWheel={(e) => e.stopPropagation()}>
          {hidden > 0 && <CutLine count={`${hidden} earlier`} show={() => setShowAll(true)} />}
          {events.map((ev) => (
            <div key={ev.event_key} className="rounded border border-border bg-background px-2 py-1 text-xs">
              <div className="font-mono text-muted-foreground">{formatAge(now - ev.received_unix_secs)}</div>
              <div className="truncate text-foreground">{eventStatusMeta(ev.disposition).label}</div>
            </div>
          ))}
        </div>
      )}
      {sourceHref && (
        <a href={sourceHref} target="_blank" rel="noreferrer" onPointerDown={(e) => e.stopPropagation()}
          className={cn("mt-auto inline-flex h-6 w-fit items-center gap-1 rounded border border-border px-2 text-xs text-muted-foreground hover:text-foreground", focusRing)}>
          Source <ExternalLinkIcon aria-hidden className="size-3" />
        </a>
      )}
    </div>
  );
}

function HubNodeBody({ node, onOpenChat }: { node: CanvasNode; onOpenChat: (id: string) => void }) {
  const c = node.hubCounts;
  const sessionId = node.sessionId;
  if (!c) return null;

  return (
    <div className="flex flex-1 flex-col gap-1.5 text-xs">
      <div className="flex justify-between"><span className="text-muted-foreground">Pending</span><span className={c.pending > 0 ? "text-waiting" : "text-foreground"}>{c.pending} queued · {c.sent} sent</span></div>
      <div className="flex justify-between"><span className="text-muted-foreground">Active</span><span className="text-foreground">{plural(c.active, "chat")}</span></div>
      <div className="flex justify-between"><span className="text-muted-foreground">Needs you</span><span className={c.waiting > 0 ? "text-waiting" : "text-foreground"}>{c.waiting}</span></div>
      <div className="flex justify-between"><span className="text-muted-foreground">Events</span><span className="text-muted-foreground">{c.eventsLoaded} loaded</span></div>
      <div className="flex-1" />
      {sessionId && (
        <Button type="button" size="sm" variant="outline" className="h-6 px-2 text-xs"
          onPointerDown={(e) => e.stopPropagation()} onClick={() => onOpenChat(sessionId)}>
          Open Lead chat
        </Button>
      )}
    </div>
  );
}

function DeliverNodeBody({ node }: { node: CanvasNode }) {
  const prHref = safeUrl(node.draftPrUrl ?? undefined);
  const holders = node.holdingWorkers ?? [];

  return (
    <div className="flex flex-col gap-1.5 text-xs">
      <div className="flex justify-between gap-2"><span className="text-muted-foreground">Status</span><span className="truncate text-foreground">{node.detail}</span></div>
      {holders.length > 0 && (
        <div className="flex justify-between gap-2"><span className="text-muted-foreground">Held by</span><span className="truncate font-mono text-waiting">{holders.map((w) => w.id).join(", ")}</span></div>
      )}
      {prHref && (
        <a href={prHref} target="_blank" rel="noreferrer" onPointerDown={(e) => e.stopPropagation()}
          className={cn("mt-1 inline-flex h-6 w-fit items-center gap-1 rounded border border-border px-2 text-foreground hover:bg-selected", focusRing)}>
          Draft PR <ExternalLinkIcon aria-hidden className="size-3" />
        </a>
      )}
    </div>
  );
}

function MapClusterBody({ node, onSelectTarget }: { node: CanvasNode; onSelectTarget: (target: CanvasTarget) => void }) {
  const rowId = node.rowId;
  const itemKey = node.itemKey;

  return (
    <div className="flex flex-1 flex-col justify-between gap-1.5 text-xs">
      {node.detail && (
        <p className={node.kind === "map_event" ? "line-clamp-2 text-xs text-foreground" : "truncate font-mono text-xs text-muted-foreground"}>
          {node.detail}
        </p>
      )}
      {node.kind === "map_cluster" && rowId && itemKey && (
        <div className="flex items-center justify-between gap-2">
          <span className="font-mono text-xs text-muted-foreground">{node.selected ? "Selected path" : node.badge}</span>
          <Button type="button" size="sm" variant="outline" className="h-6 px-2 text-xs"
            onPointerDown={(e) => e.stopPropagation()}
            onClick={(e) => {
              e.stopPropagation();
              onSelectTarget({ kind: "item", rowId, itemKey });
            }}>
            {node.tone === "waiting" ? "Open full question card ↗" : "Open item ↗"}
          </Button>
        </div>
      )}
    </div>
  );
}

function StaticNodeBody({
  node,
  now,
  onOpenChat,
  onSelectTarget,
}: {
  node: CanvasNode;
  now: number;
  onOpenChat: (id: string) => void;
  onSelectTarget: (target: CanvasTarget) => void;
}) {
  switch (node.kind) {
    case "event":
    case "queued_next":
      return <EventNodeBody node={node} now={now} />;

    case "hub":
      return <HubNodeBody node={node} onOpenChat={onOpenChat} />;

    case "deliver":
      return <DeliverNodeBody node={node} />;

    case "map_cluster":
    case "map_event":
      return <MapClusterBody node={node} onSelectTarget={onSelectTarget} />;

    case "decision":
      return (
        <div className="flex flex-col gap-1.5 text-xs">
          <span className="w-fit rounded bg-selected px-1.5 py-0.5 font-mono text-xs text-foreground">{node.badge}</span>
          <span className="text-foreground">{node.detail}</span>
          {node.workspace && <span className="truncate font-mono text-xs text-muted-foreground">{node.workspace}</span>}
        </div>
      );

    case "candidate":
    case "lead":
    case "chat":
    case "worker":
    case "workers_group":
      return <p className="text-xs text-muted-foreground">{node.detail}</p>;
  }
}

function NodeHeader({
  node,
  panMode,
  onStartDrag,
  onOpenChat,
}: {
  node: CanvasNode;
  panMode: boolean;
  onStartDrag: (e: React.PointerEvent) => void;
  onOpenChat: (id: string) => void;
}) {
  const sessionId = node.sessionId;
  const showTab = Boolean(sessionId) && (node.kind === "chat" || node.kind === "lead");

  return (
    <header
      onPointerDown={panMode ? undefined : onStartDrag}
      className={cn(
        "flex h-[34px] shrink-0 cursor-grab items-center gap-1.5 border-b border-border px-2.5 active:cursor-grabbing",
        node.tone === "waiting" ? "bg-waiting/15" : node.tone === "failed" ? "bg-failed/15" : "bg-background",
      )}
    >
      <StageMark state={node.stageState} label={node.title} />
      <span className={cn("min-w-0 flex-1 truncate text-xs font-semibold", node.tone === "ghost" ? "text-muted-foreground" : "text-foreground")}>
        {node.title}
      </span>

      {node.badge && node.kind !== "decision" && (
        <span className="shrink-0 rounded-full border border-border px-1.5 py-0.5 text-xs text-muted-foreground">{node.badge}</span>
      )}
      {node.subtitle && <span className="shrink-0 font-mono text-xs text-muted-foreground">{node.subtitle}</span>}

      {showTab && sessionId && (
        <button type="button" onPointerDown={(e) => e.stopPropagation()}
          onClick={(e) => {
            e.stopPropagation();
            onOpenChat(sessionId);
          }}
          className={cn("shrink-0 rounded border border-border px-1.5 py-0.5 text-xs text-muted-foreground hover:bg-selected hover:text-foreground", focusRing)}>
          Tab ↗
        </button>
      )}
    </header>
  );
}

const TONE_BORDER: Record<CanvasTone, string> = {
  neutral: "border-border bg-surface",
  focus: "border-[1.5px] border-foreground bg-surface shadow-2",
  waiting: "border-[1.5px] border-waiting bg-surface shadow-2",
  failed: "border-[1.5px] border-failed bg-surface",
  done: "border-border bg-surface",
  ghost: "border-dashed border-menu-border bg-background",
  dim: "border-border bg-background opacity-75 hover:opacity-100",
};

export const CanvasNodeCard = memo(function CanvasNodeCard({
  app,
  node,
  now,
  offline,
  panMode,
  isFocused,
  onFocus,
  onStartDrag,
  onOpenChat,
  onSelectTarget,
  onJumpToWaiting,
}: {
  app: App;
  node: CanvasNode;
  now: number;
  offline: boolean;
  panMode: boolean;
  isFocused: boolean;
  onFocus: (node: CanvasNode) => void;
  onStartDrag: (node: CanvasNode, e: React.PointerEvent) => void;
  onOpenChat: (id: string) => void;
  onSelectTarget: (target: CanvasTarget) => void;
  onJumpToWaiting?: (workerId: string) => void;
}) {
  const isLive = (node.kind === "chat" && node.stageState !== "bypass")
    || node.kind === "worker"
    || (node.kind === "lead" && Boolean(node.pendingRow));
  const handleFocus = () => onFocus(node);
  const handleStartDrag = (e: React.PointerEvent) => onStartDrag(node, e);

  return (
    <article
      style={{ left: node.x, top: node.y, width: node.w, height: node.h }}
      tabIndex={0}
      onClick={handleFocus}
      onFocusCapture={handleFocus}
      onPointerDown={panMode ? undefined : (e) => e.stopPropagation()}
      className={cn(
        "absolute flex flex-col overflow-hidden rounded-xl border transition-opacity",
        focusRing,
        TONE_BORDER[node.tone],
        isFocused && "ring-1 ring-ring",
      )}
    >
      <NodeHeader node={node} panMode={panMode} onStartDrag={handleStartDrag} onOpenChat={onOpenChat} />
      <div className="flex min-h-0 flex-1 flex-col p-2.5">
        {isLive ? (
          <LiveSessionBody app={app} node={node} offline={offline} isFocused={isFocused} onFocusNode={handleFocus} />
        ) : node.kind === "workers_group" ? (
          <WorkersGroupBody workers={node.workers ?? []} onJumpToWaiting={onJumpToWaiting} />
        ) : (
          <StaticNodeBody node={node} now={now} onOpenChat={onOpenChat} onSelectTarget={onSelectTarget} />
        )}
      </div>
    </article>
  );
});
