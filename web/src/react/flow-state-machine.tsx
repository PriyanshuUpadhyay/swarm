import { ArrowRightIcon, ChevronDownIcon, ChevronRightIcon, ExternalLinkIcon } from "lucide-react";
import { Button } from "../components/ui/button";
import { formatAge } from "../core/age";
import { safeUrl } from "../core/changes";
import { eventStatusMeta, sourceLabel, type FlowEvent } from "../core/flow";
import {
  FLOW_STAGES,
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
  if (glyph) return <StatusGlyph status={glyph} label={label} />;
  if (state === "bypass") {
    return <span aria-label={`${label}: bypassed`} className="inline-block size-1.5 rounded-full bg-glyph-unlit" />;
  }
  return <span aria-label={`${label}: not started`} className="inline-block size-2.5 rounded-full border border-glyph-unlit" />;
}

function segmentClass(prev: StageState, next: StageState): string {
  if (prev === "bypass" || next === "bypass") return "h-0 border-t border-dashed border-glyph-unlit";
  if (prev === "done" && next === "done") return "h-px bg-done";
  if (prev === "done" && next === "waiting") return "h-px bg-waiting";
  if (prev === "done" && next === "failed") return "h-px bg-failed";
  return "h-px bg-border";
}

export function StageTrackHeader() {
  return (
    <div className="hidden items-center gap-3 border-t border-border bg-surface px-3 py-1.5 text-xs font-medium text-muted-foreground md:flex">
      <span className="min-w-0 flex-1 pl-6">Event &amp; triggered chat</span>
      <div className="grid w-[260px] shrink-0 grid-cols-5 text-center lg:w-[290px]">
        {FLOW_STAGES.map((stage) => <span key={stage}>{stage}</span>)}
      </div>
      <span className="w-[120px] shrink-0 text-right">Action</span>
      <span className="w-[44px] shrink-0 text-right">Age</span>
    </div>
  );
}

export function StageTrackBar({ track }: { track: StageTrack }) {
  return (
    <div className="hidden w-[260px] shrink-0 grid-cols-5 items-center md:grid lg:w-[290px]" aria-label="5-stage progress">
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

export function StageStrip({
  stages,
  events,
  now,
  onOpenCanvas,
  canvasLabel = "Open canvas ↗",
}: {
  stages: readonly StageNodeInfo[];
  events: readonly FlowEvent[];
  now: number;
  onOpenCanvas?: () => void;
  canvasLabel?: string;
}) {
  return (
    <div className="grid gap-2.5 border-t border-border bg-surface px-3 py-3 pl-9">
      <div className="grid gap-2 lg:flex lg:items-stretch lg:gap-0">
        {stages.map((node, i) => (
          <div key={node.step} className="flex min-w-0 flex-1 items-center">
            <div className={cn("flex min-w-0 flex-1 flex-col gap-1 rounded-lg border px-2.5 py-2", NODE_SURFACE[node.state])}>
              <div className="flex items-center gap-1.5">
                <StageMark state={node.state} label={node.name} />
                <span className={cn("truncate text-xs font-semibold", node.state === "bypass" && "font-medium text-muted-foreground")}>
                  {node.step}. {node.name}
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

      <EventHistoryLog events={events} now={now} onOpenCanvas={onOpenCanvas} canvasLabel={canvasLabel} />
    </div>
  );
}

function EventHistoryLog({
  events,
  now,
  onOpenCanvas,
  canvasLabel,
}: {
  events: readonly FlowEvent[];
  now: number;
  onOpenCanvas?: () => void;
  canvasLabel: string;
}) {
  return (
    <div className="overflow-hidden rounded-md border border-border bg-background">
      <div className="flex items-center gap-2 border-b border-border bg-surface px-2.5 py-1.5 text-xs text-muted-foreground">
        <span className="font-medium">Linked events ({events.length} loaded)</span>
        <div className="flex-1" />
        {onOpenCanvas && (
          <Button type="button" size="sm" variant="outline" className="h-6 px-2 text-xs" onClick={onOpenCanvas}>
            {canvasLabel}
          </Button>
        )}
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

export function PendingMachineRowItem({
  row,
  now,
  expanded,
  leadSessionId,
  onToggle,
  onOpenLead,
  onOpenCanvas,
}: {
  row: PendingMachineRow;
  now: number;
  expanded: boolean;
  leadSessionId: string | null;
  onToggle: () => void;
  onOpenLead: (id: string) => void;
  onOpenCanvas: () => void;
}) {
  return (
    <li className={cn("bg-background", expanded && "bg-hover/60")}>
      <div className="flex min-w-0 items-center gap-3 px-3 py-2">
        <button type="button" onClick={onToggle} aria-expanded={expanded}
          className={cn("flex min-w-0 flex-1 items-start gap-2 text-left", focusRing)}>
          <span className="mt-0.5 text-muted-foreground">
            {expanded ? <ChevronDownIcon aria-hidden className="size-3.5" /> : <ChevronRightIcon aria-hidden className="size-3.5" />}
          </span>
          <span className="mt-0.5"><StatusGlyph status={row.glyphStatus} label={row.badge} /></span>
          <span className="grid min-w-0 flex-1 gap-0.5">
            <span className="flex min-w-0 items-center gap-1.5">
              <span className="shrink-0 rounded-full border border-border px-1.5 py-0.5 text-xs text-muted-foreground">{sourceLabel(row.source)}</span>
              <span className="min-w-0 truncate font-medium text-foreground">{row.title}</span>
            </span>
            <span className="flex min-w-0 items-center gap-1.5 text-xs text-muted-foreground">
              <span className={cn("shrink-0 rounded px-1.5 py-0.5 font-mono", row.kind === "pending" ? "bg-selected text-waiting" : "bg-selected text-foreground")}>{row.badge}</span>
              <span className={cn("min-w-0 truncate", dataText)}>{row.detail}</span>
            </span>
          </span>
        </button>

        <StageTrackBar track={row.track} />

        <div className="flex w-[120px] shrink-0 items-center justify-end gap-1.5">
          {leadSessionId && (
            <Button type="button" size="sm" variant="outline" className="h-6 px-2 text-xs"
              onClick={() => onOpenLead(leadSessionId)}>Open Lead</Button>
          )}
        </div>
        <span className="w-[44px] shrink-0 text-right font-mono text-xs text-muted-foreground tabular-nums">
          {formatAge(now - row.timestampUnixSecs)}
        </span>
      </div>

      {expanded && <StageStrip stages={row.stages} events={row.linkedEvents} now={now} onOpenCanvas={onOpenCanvas} />}
    </li>
  );
}

export function PreLeadExitRowItem({ row, now }: { row: PreLeadExitRow; now: number }) {
  return (
    <li className="flex min-w-0 items-center gap-3 px-3 py-2 text-xs">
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
      <StageTrackBar track={row.track} />
      <span className="w-[120px] shrink-0" />
      <span className="w-[44px] shrink-0 text-right font-mono text-muted-foreground tabular-nums">{formatAge(now - row.timestampUnixSecs)}</span>
    </li>
  );
}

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
  if (row.sessionId) {
    return (
      <>
        {prHref && (
          <a href={prHref} target="_blank" rel="noreferrer"
            className={cn("inline-flex h-6 items-center gap-1 rounded border border-border px-1.5 text-xs text-foreground hover:bg-selected", focusRing)}>
            PR <ExternalLinkIcon aria-hidden className="size-3" />
          </a>
        )}
        <Button type="button" size="sm" variant="outline" className="h-6 px-2 text-xs"
          onClick={() => onOpenChat(row.sessionId ?? "")}>Open chat</Button>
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

export function DecisionMachineRowItem({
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
  onToggle: () => void;
  onOpenChat: (id: string) => void;
  onOpenLead: (id: string) => void;
  onOpenCanvas: () => void;
}) {
  return (
    <li className={cn("bg-background", expanded && "bg-hover/60")} data-testid="flow-decision-row">
      <div className="flex min-w-0 items-center gap-3 px-3 py-2">
        <button type="button" onClick={onToggle} aria-expanded={expanded}
          className={cn("flex min-w-0 flex-1 items-start gap-2 text-left", focusRing)}>
          <span className="mt-0.5 text-muted-foreground">
            {expanded ? <ChevronDownIcon aria-hidden className="size-3.5" /> : <ChevronRightIcon aria-hidden className="size-3.5" />}
          </span>
          <span className="mt-0.5"><StatusGlyph status={row.glyphStatus} label={row.badge} /></span>
          <span className="grid min-w-0 flex-1 gap-0.5">
            <span className="flex min-w-0 items-center gap-1.5">
              <span className="shrink-0 rounded-full border border-border px-1.5 py-0.5 text-xs text-muted-foreground">{sourceLabel(row.source)}</span>
              <span className="min-w-0 truncate font-medium text-foreground">{row.title}</span>
              {row.eventCount > 1 && (
                <span className="shrink-0 rounded border border-border px-1.5 py-0.5 font-mono text-xs text-muted-foreground">
                  {row.eventCount} events
                </span>
              )}
            </span>
            <span className="flex min-w-0 items-center gap-1.5 text-xs text-muted-foreground">
              <span className={cn("shrink-0 rounded px-1.5 py-0.5 font-mono", BADGE_CLASS[row.badgeTone])}>{row.badge}</span>
              <span className={cn("min-w-0 truncate", dataText)}>{row.detail}</span>
            </span>
          </span>
        </button>

        <StageTrackBar track={row.track} />

        <div className="flex w-[120px] shrink-0 items-center justify-end gap-1.5">
          <DecisionRowActions row={row} leadSessionId={leadSessionId} onOpenChat={onOpenChat} onOpenLead={onOpenLead} />
        </div>
        <span className="w-[44px] shrink-0 text-right font-mono text-xs text-muted-foreground tabular-nums">
          {formatAge(now - row.timestampUnixSecs)}
        </span>
      </div>

      {expanded && <StageStrip stages={row.stages} events={row.linkedEvents} now={now} onOpenCanvas={onOpenCanvas} />}
    </li>
  );
}

const EMPTY_STAGES: readonly StageNodeInfo[] = [
  { step: 1, name: "Event", state: "todo", headline: "Slack · PR · Linear", detail: "Mention, review, or label", connectorLabel: "queue" },
  { step: 2, name: "Lead", state: "todo", headline: "Persistent Flow Lead", detail: "Inspects open chats", connectorLabel: "decide" },
  { step: 3, name: "Decision", state: "todo", headline: "Spawn · Follow up", detail: "or Notify DM · Skip", connectorLabel: "run" },
  { step: 4, name: "Chat", state: "todo", headline: "Worktree chat", detail: "Runs & asks if blocked", connectorLabel: "send" },
  { step: 5, name: "Deliver", state: "todo", headline: "Private self-DM", detail: "Summary & Draft PR link" },
];

export function EmptyStateMachine() {
  return (
    <div className="grid gap-4 border-t border-border px-4 py-7 text-center">
      <div className="grid gap-1">
        <p className="text-sm font-semibold text-foreground">No events recorded yet.</p>
        <p className="mx-auto max-w-xl text-xs text-muted-foreground">
          Mention yourself in a Slack channel, request a PR review, or label a Linear issue. Pending events queue above; decided chats and skipped items appear here on this 5-stage track.
        </p>
      </div>
      <div className="grid gap-2 text-left lg:flex lg:items-stretch lg:gap-0">
        {EMPTY_STAGES.map((node, i) => (
          <div key={node.step} className="flex min-w-0 flex-1 items-center">
            <div className="flex min-w-0 flex-1 flex-col gap-1 rounded-lg border border-border bg-surface px-2.5 py-2">
              <div className="flex items-center gap-1.5">
                <StageMark state="todo" label={node.name} />
                <span className="truncate text-xs font-semibold text-foreground">{node.step}. {node.name}</span>
              </div>
              <span className="truncate text-xs text-foreground">{node.headline}</span>
              <span className="truncate font-mono text-xs text-muted-foreground">{node.detail}</span>
            </div>
            {i < EMPTY_STAGES.length - 1 && (
              <div className="hidden w-11 shrink-0 flex-col items-center justify-center gap-0.5 lg:flex">
                <ArrowRightIcon aria-hidden className="size-3.5 text-muted-foreground" />
                {node.connectorLabel && <span className="font-mono text-xs text-muted-foreground">{node.connectorLabel}</span>}
              </div>
            )}
          </div>
        ))}
      </div>
    </div>
  );
}
