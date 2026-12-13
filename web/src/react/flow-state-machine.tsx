import { ArrowRightIcon, ChevronDownIcon, ChevronRightIcon, ExternalLinkIcon } from "lucide-react";
import { memo, type ReactNode } from "react";
import { Button } from "../components/ui/button";
import { formatAge } from "../core/age";
import { safeUrl } from "../core/changes";
import { plural } from "../core/count";
import { eventStatusMeta, sourceLabel, type FlowEvent } from "../core/flow";
import { decisionTarget, pendingTarget, type CanvasTarget } from "../core/flow-canvas";
import {
  FLOW_STAGES,
  pendingLeadPhase,
  stageHeading,
  stageNode,
  type DecisionMachineRow,
  type PendingMachineRow,
  type PreLeadExitRow,
  type StageNodeInfo,
  type StageState,
  type StageTrack,
} from "../core/flow-machine";
import { cn } from "../lib/utils";
import { dataText, focusRing } from "./flow-rows";
import { StatusGlyph, type Status } from "./status";

function stageToGlyph(state: StageState): Status | null {
  switch (state) {
    case "done": return "done";
    case "working": return "working";
    case "waiting": return "blocked";
    case "failed": return "error";
    case "ended": return "ended";
    case "bypass":
    case "todo":
      return null;
  }
}

export function StageMark({ state, label }: { state: StageState; label: string }) {
  const glyph = stageToGlyph(state);
  if (glyph) return <StatusGlyph status={glyph} label={`${label}: ${state}`} />;
  if (state === "bypass") {
    return <span role="img" aria-label={`${label}: bypassed`} className="inline-block size-1.5 rounded-full bg-glyph-unlit" />;
  }
  return <span role="img" aria-label={`${label}: not started`} className="inline-block size-2.5 rounded-full border border-glyph-unlit" />;
}

function segmentClass(prev: StageState, next: StageState): string {
  if (prev === "bypass" || next === "bypass") return "h-0 border-t border-dashed border-glyph-unlit";
  if (prev === "done" && next === "done") return "h-px bg-done";
  if (prev === "done" && next === "waiting") return "h-px bg-waiting";
  if (prev === "done" && next === "failed") return "h-px bg-failed";
  return "h-px bg-border";
}

const TRACK_COL_W = "w-[260px] @[960px]:w-[290px]";
const ACTION_COL_W = "min-w-[208px]";
const ACTION_COL_W_WIDE = "@[760px]:min-w-[208px]";
const AGE_COL_W = "w-[44px]";

export function StageTrackHeader() {
  return (
    <div className="hidden items-center gap-3 border-t border-border bg-surface px-3 py-1.5 text-xs font-medium text-muted-foreground @[760px]:flex">
      <span className="min-w-0 flex-1 pl-6">Event &amp; triggered chat</span>
      <div className={cn("grid shrink-0 grid-cols-5 text-center", TRACK_COL_W)}>
        {FLOW_STAGES.map((stage) => <span key={stage}>{stage}</span>)}
      </div>
      <span className={cn("shrink-0 text-right", ACTION_COL_W)}>Action</span>
      <span className={cn("shrink-0 text-right", AGE_COL_W)}>Age</span>
    </div>
  );
}

function StageTrackBar({ track }: { track: StageTrack }) {
  return (
    <div className={cn("hidden shrink-0 grid-cols-5 items-center @[760px]:grid", TRACK_COL_W)} role="group" aria-label="5-stage progress">
      {track.map((state, idx) => (
        <div key={FLOW_STAGES[idx]} className="flex items-center">
          <span className={cn("flex-1", idx === 0 ? "opacity-0" : segmentClass(track[idx - 1], state))} />
          <span className="mx-0.5 flex size-4 shrink-0 items-center justify-center">
            <StageMark state={state} label={FLOW_STAGES[idx]} />
          </span>
          <span className={cn("flex-1", idx === track.length - 1 ? "opacity-0" : segmentClass(state, track[idx + 1]))} />
        </div>
      ))}
    </div>
  );
}

const NODE_SURFACE: Record<StageState, string> = {
  done: "border-border bg-background",
  working: "border-foreground bg-selected",
  waiting: "border-waiting bg-waiting/10",
  failed: "border-failed bg-failed/10",
  ended: "border-border bg-background",
  bypass: "border-dashed border-border bg-surface text-muted-foreground",
  todo: "border-border bg-background text-muted-foreground",
};

function StageNodesRow({ stages, surfaceClass }: { stages: readonly StageNodeInfo[]; surfaceClass?: string }) {
  return (
    <div className="grid gap-2 text-left lg:flex lg:items-stretch lg:gap-0">
      {stages.map((node, i) => (
        <div key={node.step} className="flex min-w-0 flex-1 items-center">
          <div className={cn("flex min-w-0 flex-1 flex-col gap-1 rounded-lg border px-2.5 py-2", surfaceClass ?? NODE_SURFACE[node.state])}>
            <div className="flex items-center gap-1.5">
              <StageMark state={node.state} label={node.name} />
              <span className={cn("truncate text-xs font-semibold", node.state === "bypass" && "font-medium text-muted-foreground")}>
                {stageHeading(node.step)}
              </span>
            </div>

            <span className="truncate text-xs text-foreground">{node.headline}</span>
            <span className="truncate font-mono text-xs text-muted-foreground">{node.detail}</span>

            {node.branches && (
              <div className="mt-0.5 flex flex-wrap gap-1">
                {node.branches.map((branch) => (
                  <span key={branch} className="rounded border border-border px-1.5 py-0.5 font-mono text-xs text-muted-foreground">{branch}</span>
                ))}
              </div>
            )}
          </div>
          {i < stages.length - 1 && (
            <div className="hidden w-11 shrink-0 flex-col items-center justify-center gap-0.5 lg:flex">
              <ArrowRightIcon aria-hidden className="size-3.5 text-muted-foreground" />
              {node.connectorLabel && <span className="font-mono text-xs text-muted-foreground">{node.connectorLabel}</span>}
            </div>
          )}
        </div>
      ))}
    </div>
  );
}

function StageStrip({
  stages,
  events,
  now,
  onOpenCanvas,
}: {
  stages: readonly StageNodeInfo[];
  events: readonly FlowEvent[];
  now: number;
  onOpenCanvas: () => void;
}) {
  return (
    <div className="grid gap-2.5 border-t border-border bg-surface px-3 py-3 pl-9">
      <StageNodesRow stages={stages} />
      <EventHistoryLog events={events} now={now} onOpenCanvas={onOpenCanvas} />
    </div>
  );
}

function EventHistoryLog({
  events,
  now,
  onOpenCanvas,
}: {
  events: readonly FlowEvent[];
  now: number;
  onOpenCanvas: () => void;
}) {
  return (
    <div className="overflow-hidden rounded-md border border-border bg-background">
      <div className="flex items-center gap-2 border-b border-border bg-surface px-2.5 py-1.5 text-xs text-muted-foreground">
        <span className="font-medium">Linked events ({events.length} loaded)</span>
        <div className="flex-1" />
        <Button type="button" size="sm" variant="outline" className="h-6 px-2 text-xs" onClick={onOpenCanvas}>
          Open canvas ↗
        </Button>
      </div>
      {events.length === 0 ? (
        <p className="px-2.5 py-2 text-xs text-muted-foreground">No linked event records in the loaded window.</p>
      ) : (
        <ul className="divide-y divide-border">
          {events.map((ev) => {
            const meta = eventStatusMeta(ev.disposition);
            return (
              <li key={ev.event_key} className="flex flex-wrap items-center gap-2 px-2.5 py-1.5 text-xs">
                <span className="w-11 shrink-0 font-mono text-muted-foreground tabular-nums">{formatAge(now - ev.received_unix_secs)}</span>
                <StatusGlyph status={meta.status} label={meta.label} />
                <span className="min-w-0 flex-1 truncate text-foreground">{ev.title ?? ev.event_key}</span>
                <span className="rounded bg-selected px-1.5 py-0.5 font-mono text-foreground">{meta.label}</span>
                {meta.detail && <span className="truncate font-mono text-muted-foreground">{meta.detail}</span>}
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}

const BADGE_CLASS: Record<DecisionMachineRow["badgeTone"], string> = {
  neutral: "bg-selected text-foreground",
  waiting: "bg-selected text-waiting",
  done: "bg-selected text-done",
  failed: "bg-selected text-failed",
  skip: "bg-selected text-ended",
};

function StageRowShell({
  expanded,
  glyphStatus,
  source,
  title,
  titleExtra,
  badge,
  badgeClass,
  detail,
  track,
  actions,
  age,
  stages,
  events,
  now,
  testid,
  onToggle,
  onOpenCanvas,
}: {
  expanded: boolean;
  glyphStatus: Status | "idle";
  source: string;
  title: string;
  titleExtra?: ReactNode;
  badge: string;
  badgeClass: string;
  detail: string;
  track: StageTrack;
  actions: ReactNode;
  age: string;
  stages: readonly StageNodeInfo[];
  events: readonly FlowEvent[];
  now: number;
  testid?: string;
  onToggle: () => void;
  onOpenCanvas: () => void;
}) {
  return (
    <li className={cn("bg-background", expanded && "bg-hover/60")} data-testid={testid}>
      <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1.5 px-3 py-2 @[540px]:flex-nowrap">
        <button type="button" onClick={onToggle} aria-expanded={expanded}
          className={cn("flex min-w-[200px] flex-1 items-start gap-2 text-left", focusRing)}>
          <span className="mt-0.5 text-muted-foreground">
            {expanded ? <ChevronDownIcon aria-hidden className="size-3.5" /> : <ChevronRightIcon aria-hidden className="size-3.5" />}
          </span>
          <span className="mt-0.5"><StatusGlyph status={glyphStatus} label={badge} /></span>

          <span className="grid min-w-0 flex-1 gap-0.5">
            <span className="flex min-w-0 items-center gap-1.5">
              <span className="shrink-0 rounded-full border border-border px-1.5 py-0.5 text-xs text-muted-foreground">{sourceLabel(source)}</span>
              <span className="min-w-0 truncate font-medium text-foreground">{title}</span>
              {titleExtra}
            </span>

            <span className="flex min-w-0 items-center gap-1.5 text-xs text-muted-foreground">
              <span className={cn("shrink-0 rounded px-1.5 py-0.5 font-mono", badgeClass)}>{badge}</span>
              <span className={cn("min-w-0 truncate", dataText)}>{detail}</span>
            </span>
          </span>
        </button>

        <StageTrackBar track={track} />

        <div className={cn("ml-auto flex shrink-0 items-center justify-end gap-1.5 @[540px]:ml-0", ACTION_COL_W)}>{actions}</div>
        <span className={cn("shrink-0 text-right font-mono text-xs text-muted-foreground tabular-nums", AGE_COL_W)}>{age}</span>
      </div>

      {expanded && <StageStrip stages={stages} events={events} now={now} onOpenCanvas={onOpenCanvas} />}
    </li>
  );
}

export const PendingMachineRowItem = memo(function PendingMachineRowItem({
  row,
  now,
  expanded,
  busy,
  leadSessionId,
  onToggle,
  onOpenLead,
  onOpenCanvas,
  onResend,
  onDismiss,
}: {
  row: PendingMachineRow;
  now: number;
  expanded: boolean;
  busy: boolean;
  leadSessionId: string | null;
  onToggle: (id: string) => void;
  onOpenLead: (id: string) => void;
  onOpenCanvas: (target: CanvasTarget) => void;
  onResend: (eventKey: string) => Promise<void>;
  onDismiss: (row: PendingMachineRow) => void;
}) {
  return (
    <StageRowShell
      expanded={expanded}
      glyphStatus={row.glyphStatus}
      source={row.source}
      title={row.title}
      badge={row.badge}
      badgeClass={pendingLeadPhase(row) !== "active" ? "bg-selected text-waiting" : "bg-selected text-foreground"}
      detail={row.detail}
      track={row.track}
      age={formatAge(now - row.timestampUnixSecs)}
      stages={row.stages}
      events={row.linkedEvents}
      now={now}
      onToggle={() => onToggle(row.id)}
      onOpenCanvas={() => onOpenCanvas(pendingTarget(row))}
      actions={(
        <>
          {row.kind === "sent" && (
            <Button type="button" size="sm" variant="outline" className="h-6 px-2 text-xs"
              disabled={busy} onClick={() => void onResend(row.eventKey)}>Resend</Button>
          )}
          {row.canDismiss && (
            <Button type="button" size="sm" variant="ghost" className="h-6 px-2 text-xs text-muted-foreground hover:text-foreground"
              disabled={busy} onClick={() => onDismiss(row)}>Dismiss</Button>
          )}
          {leadSessionId && (
            <Button type="button" size="sm" variant="outline" className="h-6 px-2 text-xs"
              onClick={() => onOpenLead(leadSessionId)}>Open Lead</Button>
          )}
        </>
      )}
    />
  );
});

export const PreLeadExitRowItem = memo(function PreLeadExitRowItem({
  row,
  now,
  busy,
  onResend,
}: {
  row: PreLeadExitRow;
  now: number;
  busy: boolean;
  onResend: (eventKey: string) => Promise<void>;
}) {
  return (
    <li className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1.5 px-3 py-2 text-xs @[540px]:flex-nowrap">
      <div className="flex min-w-[200px] flex-1 items-center gap-3">
        <span className="w-3.5 shrink-0" />
        <StatusGlyph status={row.glyphStatus} label={row.badge} />
        <div className="grid min-w-0 flex-1 gap-0.5">
          <div className="flex min-w-0 items-center gap-1.5">
            <span className="shrink-0 rounded-full border border-border px-1.5 py-0.5 text-muted-foreground">{sourceLabel(row.source)}</span>
            <span className="min-w-0 truncate text-foreground">{row.title}</span>
          </div>
          <div className="flex min-w-0 items-center gap-1.5 text-muted-foreground">
            <span className={cn("shrink-0 rounded bg-selected px-1.5 py-0.5 font-mono", row.glyphStatus === "error" ? "text-failed" : "text-ended")}>{row.badge}</span>
            <span className="min-w-0 truncate font-mono">{row.detail}</span>
          </div>
        </div>
      </div>
      <StageTrackBar track={row.track} />
      {row.canResend ? (
        <div className={cn("ml-auto flex shrink-0 items-center justify-end gap-1.5 @[540px]:ml-0", ACTION_COL_W_WIDE)}>
          <Button type="button" size="sm" variant="outline" className="h-6 px-2 text-xs"
            disabled={busy} onClick={() => void onResend(row.eventKey)}>Resend</Button>
        </div>
      ) : (
        <span aria-hidden className={cn("hidden shrink-0 @[760px]:block", ACTION_COL_W)} />
      )}
      <span className={cn("ml-auto shrink-0 text-right font-mono text-muted-foreground tabular-nums @[540px]:ml-0", AGE_COL_W)}>{formatAge(now - row.timestampUnixSecs)}</span>
    </li>
  );
});

function DecisionRowActions({
  row,
  leadSessionId,
  onOpenChat,
  onOpenLead,
}: {
  row: DecisionMachineRow;
  leadSessionId: string | null;
  onOpenChat: (id: string) => void;
  onOpenLead: (id: string) => void;
}) {
  const srcHref = safeUrl(row.sourceUrl ?? undefined);
  const prHref = safeUrl(row.draftPrUrl ?? undefined);

  const sessionId = row.sessionId;
  if (sessionId) {
    return (
      <>
        {prHref && (
          <a href={prHref} target="_blank" rel="noreferrer"
            className={cn("inline-flex h-6 items-center gap-1 rounded border border-border px-1.5 text-xs text-foreground hover:bg-selected", focusRing)}>
            PR <ExternalLinkIcon aria-hidden className="size-3" />
          </a>
        )}
        <Button type="button" size="sm" variant="outline" className="h-6 px-2 text-xs"
          onClick={() => onOpenChat(sessionId)}>Open chat</Button>
      </>
    );
  }

  if (srcHref) {
    return (
      <a href={srcHref} target="_blank" rel="noreferrer"
        className={cn("inline-flex h-6 items-center gap-1 rounded border border-border px-2 text-xs text-muted-foreground hover:text-foreground", focusRing)}>
        Source <ExternalLinkIcon aria-hidden className="size-3" />
      </a>
    );
  }

  if (leadSessionId) {
    return (
      <Button type="button" size="sm" variant="outline" className="h-6 px-2 text-xs"
        onClick={() => onOpenLead(leadSessionId)}>Open Lead</Button>
    );
  }

  return null;
}

export const DecisionMachineRowItem = memo(function DecisionMachineRowItem({
  row,
  now,
  expanded,
  leadSessionId,
  onToggle,
  onOpenChat,
  onOpenLead,
  onOpenCanvas,
}: {
  row: DecisionMachineRow;
  now: number;
  expanded: boolean;
  leadSessionId: string | null;
  onToggle: (id: string) => void;
  onOpenChat: (id: string) => void;
  onOpenLead: (id: string) => void;
  onOpenCanvas: (target: CanvasTarget) => void;
}) {
  return (
    <StageRowShell
      expanded={expanded}
      testid="flow-decision-row"
      glyphStatus={row.glyphStatus}
      source={row.source}
      title={row.title}
      titleExtra={row.eventCount > 1 ? (
        <span className="shrink-0 rounded border border-border px-1.5 py-0.5 font-mono text-xs text-muted-foreground">
          {plural(row.eventCount, "event")}
        </span>
      ) : undefined}
      badge={row.badge}
      badgeClass={BADGE_CLASS[row.badgeTone]}
      detail={row.detail}
      track={row.track}
      age={formatAge(now - row.timestampUnixSecs)}
      stages={row.stages}
      events={row.linkedEvents}
      now={now}
      onToggle={() => onToggle(row.id)}
      onOpenCanvas={() => onOpenCanvas(decisionTarget(row))}
      actions={<DecisionRowActions row={row} leadSessionId={leadSessionId} onOpenChat={onOpenChat} onOpenLead={onOpenLead} />}
    />
  );
});

const EMPTY_STAGES: readonly StageNodeInfo[] = [
  stageNode(1, "todo", "Slack · PR · Linear", "Mention, review, or label", { connectorLabel: "queue" }),
  stageNode(2, "todo", "Persistent Flow Lead", "Inspects open chats", { connectorLabel: "decide" }),
  stageNode(3, "todo", "Spawn · Follow up", "or Notify DM · Skip", { connectorLabel: "run" }),
  stageNode(4, "todo", "Worktree chat", "Runs & asks if blocked", { connectorLabel: "send" }),
  stageNode(5, "todo", "Private self-DM", "Summary & Draft PR link"),
];

export function EmptyStateMachine({ hasAnyEvents }: { hasAnyEvents: boolean }) {
  return (
    <div className="grid gap-4 border-t border-border px-4 py-7 text-center">
      <div className="grid gap-1">
        <p className="text-sm font-semibold text-foreground">
          {hasAnyEvents ? "No decisions recorded yet." : "No events recorded yet."}
        </p>
        <p className="mx-auto max-w-xl text-xs text-muted-foreground">
          Mention yourself in a Slack channel, request a PR review, or label a Linear issue. Pending events queue above; decided chats and skipped items appear here on this 5-stage track.
        </p>
      </div>
      <StageNodesRow stages={EMPTY_STAGES} surfaceClass="border-border bg-surface" />
    </div>
  );
}
