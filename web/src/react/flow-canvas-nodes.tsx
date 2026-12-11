import { ExternalLinkIcon } from "lucide-react";
import { useState } from "react";
import { Button } from "../components/ui/button";
import { formatAge } from "../core/age";
import type { App } from "../core/app";
import { safeUrl } from "../core/changes";
import { eventStatusMeta } from "../core/flow";
import type { CanvasNode, CanvasTarget, CanvasTone } from "../core/flow-canvas";
import type { FlowWorkerSummary } from "../core/flow-machine";
import { cn } from "../lib/utils";
import { CutLine } from "./cut-line";
import { LiveSessionBody } from "./flow-canvas-live";
import { focusRing } from "./flow-rows";
import { StageMark } from "./flow-state-machine";
import { StatusGlyph } from "./status";

const WORKERS_CUT = 5;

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
  const waitingWorker = workers.find((w) => w.rank === 1);

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-1.5" onPointerDown={(e) => e.stopPropagation()}>
      <div className="flex flex-wrap items-center gap-1 text-[11px]">
        <span className="rounded-full bg-selected px-1.5 py-0.5 text-failed">{workers.filter((w) => w.rank === 0).length} failed</span>
        <span className="rounded-full bg-selected px-1.5 py-0.5 text-waiting">{workers.filter((w) => w.rank === 1).length} waiting</span>
        <span className="rounded-full bg-selected px-1.5 py-0.5 text-muted-foreground">{workers.filter((w) => w.rank === 2).length} working</span>
        {waitingWorker && onJumpToWaiting && (
          <button type="button" onClick={() => onJumpToWaiting(waitingWorker.id)}
            className="ml-auto rounded border border-waiting/50 px-1.5 py-0.5 text-waiting hover:bg-hover">
            Jump to wait
          </button>
        )}
      </div>
      <div className="flex min-h-0 flex-1 flex-col gap-1 overflow-y-auto overscroll-contain" onWheel={(e) => e.stopPropagation()}>
        {shown.map((w) => (
          <div key={w.id} className={cn(
            "flex items-center gap-1.5 rounded border px-2 py-1 text-[11px]",
            w.rank === 0 ? "border-failed/50 bg-failed/10" : w.rank === 1 ? "border-waiting/50 bg-waiting/10" : "border-border bg-background",
          )}>
            <StatusGlyph status={w.rank === 0 ? "error" : w.rank === 1 ? "blocked" : w.rank === 2 ? "working" : "done"} label={w.state} />
            <span className="min-w-0 flex-1 truncate font-mono text-foreground">{w.id}</span>
            <span className="shrink-0 font-mono text-muted-foreground">{w.state}</span>
          </div>
        ))}
      </div>
      {hidden > 0 && <CutLine count={`${hidden} more`} show={() => setShowAll(true)} />}
    </div>
  );
}

const TONE_BORDER: Record<CanvasTone, string> = {
  neutral: "border-border bg-surface shadow-1",
  focus: "border-2 border-foreground bg-surface shadow-2",
  waiting: "border-2 border-waiting bg-surface shadow-2",
  failed: "border-failed bg-surface shadow-1",
  done: "border-border bg-surface shadow-1",
  ghost: "border-dashed border-menu-border bg-background",
  dim: "border-border bg-background",
};

function EventNodeBody({ node, now }: { node: CanvasNode; now: number }) {
  const href = safeUrl(node.sourceUrl ?? undefined);
  const events = node.events ?? [];
  return (
    <div className="flex min-h-0 flex-1 flex-col gap-1.5 text-xs">
      <p className="line-clamp-2 font-medium text-foreground">{node.detail}</p>
      {events.slice(-2).map((ev) => {
        const meta = eventStatusMeta(ev.disposition);
        return (
          <div key={ev.event_key} className="rounded border border-border bg-background px-2 py-1 text-[11px]">
            <div className="font-mono text-muted-foreground">{formatAge(now - ev.received_unix_secs)} ago</div>
            <div className="truncate text-foreground">{meta.label}</div>
          </div>
        );
      })}
      <div className="flex-1" />
      {href && (
        <a href={href} target="_blank" rel="noreferrer" onPointerDown={(e) => e.stopPropagation()}
          className={cn("inline-flex h-6 w-fit items-center gap-1 rounded border border-border px-2 text-[11px] text-muted-foreground hover:text-foreground", focusRing)}>
          Source <ExternalLinkIcon aria-hidden className="size-3" />
        </a>
      )}
    </div>
  );
}

function HubNodeBody({ node, onOpenChat }: { node: CanvasNode; onOpenChat: (id: string) => void }) {
  const c = node.hubCounts;
  if (!c) return null;
  return (
    <div className="flex flex-1 flex-col gap-1.5 text-[11px]">
      <div className="flex justify-between"><span className="text-muted-foreground">Pending</span><span className={c.pending > 0 ? "text-waiting" : "text-foreground"}>{c.pending} queued · {c.sent} sent</span></div>
      <div className="flex justify-between"><span className="text-muted-foreground">Active</span><span className="text-foreground">{c.active} chat{c.active === 1 ? "" : "s"}</span></div>
      <div className="flex justify-between"><span className="text-muted-foreground">Needs you</span><span className={c.waiting > 0 ? "text-waiting" : "text-foreground"}>{c.waiting}</span></div>
      <div className="flex justify-between"><span className="text-muted-foreground">Events</span><span className="text-muted-foreground">{c.eventsLoaded} loaded</span></div>
      <div className="flex-1" />
      {node.sessionId && (
        <Button type="button" size="sm" variant="outline" className="h-6 px-2 text-[11px]"
          onPointerDown={(e) => e.stopPropagation()} onClick={() => onOpenChat(node.sessionId ?? "")}>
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
    <div className="flex flex-col gap-1.5 text-[11px]">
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
  return (
    <div className="flex flex-1 flex-col justify-between gap-1.5 text-xs">
      {node.detail && (
        <p className={node.kind === "map_event" ? "line-clamp-2 text-xs text-foreground" : "truncate font-mono text-[11px] text-muted-foreground"}>
          {node.detail}
        </p>
      )}
      {node.kind === "map_cluster" && node.itemKey && (
        <div className="flex items-center justify-between gap-2">
          <span className="font-mono text-[11px] text-muted-foreground">{node.selected ? "Selected path" : node.badge}</span>
          <Button type="button" size="sm" variant="outline" className="h-6 px-2 text-[11px]"
            onPointerDown={(e) => e.stopPropagation()}
            onClick={() => onSelectTarget({ kind: "item", itemKey: node.itemKey ?? "" })}>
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
  if (node.kind === "event" || node.kind === "queued_next") return <EventNodeBody node={node} now={now} />;
  if (node.kind === "hub") return <HubNodeBody node={node} onOpenChat={onOpenChat} />;
  if (node.kind === "deliver") return <DeliverNodeBody node={node} />;
  if (node.kind === "map_cluster" || node.kind === "map_event") return <MapClusterBody node={node} onSelectTarget={onSelectTarget} />;
  if (node.kind === "decision") {
    return (
      <div className="flex flex-col gap-1.5 text-xs">
        <span className="w-fit rounded bg-selected px-1.5 py-0.5 font-mono text-[11px] text-foreground">{node.badge}</span>
        <span className="text-foreground">{node.detail}</span>
        {node.workspace && <span className="truncate font-mono text-[11px] text-muted-foreground">{node.workspace}</span>}
      </div>
    );
  }
  return <p className="text-xs text-muted-foreground">{node.detail}</p>;
}

function NodeHeader({
  node,
  onStartDrag,
  onOpenChat,
}: {
  node: CanvasNode;
  onStartDrag: (e: React.PointerEvent) => void;
  onOpenChat: (id: string) => void;
}) {
  const showTab = Boolean(node.sessionId) && (node.kind === "chat" || node.kind === "lead");
  return (
    <header
      onPointerDown={onStartDrag}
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
        <span className="shrink-0 rounded-full border border-border px-1.5 py-0.5 text-[11px] text-muted-foreground">{node.badge}</span>
      )}
      {node.subtitle && <span className="shrink-0 font-mono text-[11px] text-muted-foreground">{node.subtitle}</span>}
      {showTab && (
        <button type="button" onPointerDown={(e) => e.stopPropagation()}
          onClick={(e) => { e.stopPropagation(); onOpenChat(node.sessionId ?? ""); }}
          className={cn("h-5 shrink-0 rounded border border-border px-1.5 text-[11px] text-foreground hover:bg-hover", focusRing)}>
          Tab ↗
        </button>
      )}
    </header>
  );
}

export function CanvasNodeCard({
  app,
  node,
  now,
  offline,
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
  isFocused: boolean;
  onFocus: () => void;
  onStartDrag: (e: React.PointerEvent) => void;
  onOpenChat: (id: string) => void;
  onSelectTarget: (target: CanvasTarget) => void;
  onJumpToWaiting: (workerId: string) => void;
}) {
  const isLiveSession = (node.kind === "chat" && node.stageState !== "bypass")
    || (node.kind === "lead" && Boolean(node.pendingRow))
    || node.kind === "worker";

  return (
    <article
      data-testid={`canvas-node-${node.kind}`}
      style={{ left: node.x, top: node.y, width: node.w, height: node.h }}
      onClick={onFocus}
      className={cn(
        "absolute flex flex-col overflow-hidden rounded-[10px] border select-none",
        TONE_BORDER[node.tone],
        isFocused && node.tone !== "waiting" && "ring-2 ring-ring/50",
      )}
    >
      <NodeHeader node={node} onStartDrag={onStartDrag} onOpenChat={onOpenChat} />
      <div className="flex min-h-0 flex-1 flex-col gap-1.5 overflow-hidden p-2.5 select-text">
        {node.kind === "workers_group" && node.workers ? (
          <WorkersGroupBody workers={node.workers} onJumpToWaiting={onJumpToWaiting} />
        ) : isLiveSession ? (
          <LiveSessionBody app={app} node={node} offline={offline} isFocused={isFocused} onFocusNode={onFocus} />
        ) : (
          <StaticNodeBody node={node} now={now} onOpenChat={onOpenChat} onSelectTarget={onSelectTarget} />
        )}
      </div>
    </article>
  );
}
