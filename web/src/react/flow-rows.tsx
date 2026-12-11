import { ChevronDownIcon, ChevronUpIcon, ExternalLinkIcon, TriangleAlertIcon } from "lucide-react";
import type { ReactNode } from "react";
import { Button } from "../components/ui/button";
import { formatAge } from "../core/age";
import { safeUrl } from "../core/changes";
import {
  eventStatusMeta,
  flowCount,
  itemGlyph,
  pendingStatusMeta,
  shortWorkspace,
  sourceLabel,
  type FlowEvent,
  type FlowItem,
  type FlowPendingEvent,
  type StatusBoxSummary,
  type StatusBoxTone,
} from "../core/flow";
import { StatusGlyph } from "./status";

export const focusRing = "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring";
export const dataText = "font-mono text-xs [overflow-wrap:anywhere]";
export const sectionHead = "flex flex-wrap items-center gap-2 px-3 py-2.5";
export const rowList = "divide-y divide-border border-t border-border";
export const panel = "min-w-0 rounded-lg border border-border";

export function Count({ value }: { value: number }) {
  return <span className="inline-block rounded-full bg-selected px-1.5 text-xs tabular-nums text-muted-foreground">{flowCount(value)}</span>;
}

export function SectionNote({ children }: { children: ReactNode }) {
  return <p className="border-t border-border px-3 py-2.5 text-muted-foreground">{children}</p>;
}

export function Banner({ children, failed = false }: { children: ReactNode; failed?: boolean }) {
  return <div role={failed ? "alert" : "status"} aria-live={failed ? "assertive" : "polite"}
    className={`flex min-w-0 items-start gap-2 rounded-lg border bg-surface px-3 py-2 [overflow-wrap:anywhere] ${failed ? "border-failed/35" : "border-border"}`}>
    <TriangleAlertIcon aria-hidden className={`mt-0.5 size-4 shrink-0 ${failed ? "text-failed" : "text-waiting"}`} />
    <div className="min-w-0">{children}</div>
  </div>;
}

const BOX_BORDER: Record<StatusBoxTone, string> = {
  neutral: "border-border",
  waiting: "border-waiting/40",
  failed: "border-failed/40",
};

export type StatusBoxProps = StatusBoxSummary & {
  label: string;
  onClick?: () => void;
  expanded?: boolean;
  controls?: string;
};

export function StatusBox({
  label,
  value,
  detail,
  status,
  tone,
  monoDetail = false,
  onClick,
  expanded,
  controls,
  actionHint,
}: StatusBoxProps) {
  const baseClass = `flex min-w-0 flex-col gap-1.5 rounded-lg border bg-surface p-3 text-left ${BOX_BORDER[tone]}`;

  const content = <>
    <span className="flex min-w-0 items-center justify-between gap-2 text-xs text-muted-foreground">
      <span className="font-medium">{label}</span>
      {actionHint && <span className="inline-flex shrink-0 items-center gap-0.5">
        {actionHint}
        {onClick && expanded !== undefined && (expanded
          ? <ChevronUpIcon aria-hidden className="size-3.5" />
          : <ChevronDownIcon aria-hidden className="size-3.5" />)}
      </span>}
    </span>

    <span className="flex min-w-0 items-center gap-2">
      <StatusGlyph status={status} label={value} />
      <span className="min-w-0 truncate text-sm font-semibold text-foreground">{value}</span>
    </span>
    <span className={`block min-w-0 truncate text-xs text-muted-foreground ${monoDetail ? "font-mono" : ""}`}>{detail}</span>
  </>;

  if (onClick) {
    return <button type="button" onClick={onClick} aria-expanded={expanded}
      aria-controls={expanded ? controls : undefined}
      className={`${baseClass} cursor-pointer transition-colors hover:bg-hover ${focusRing}`}>
      {content}
    </button>;
  }
  return <div className={baseClass}>{content}</div>;
}

export function ItemRow({ item, now, openChat }: {
  item: FlowItem; now: number; openChat: (sessionId: string) => void;
}) {
  const glyph = itemGlyph(item.status);
  const srcHref = safeUrl(item.source_url ?? undefined);
  const prHref = safeUrl(item.draft_pr_url ?? undefined);
  const wt = shortWorkspace(item.swarm_workspace);
  const age = formatAge(now - item.created_unix_secs);
  const sessionId = item.swarm_session_id;

  return <li className="flex min-w-0 flex-wrap items-center gap-x-2.5 gap-y-1.5 px-3 py-2.5">
    <StatusGlyph status={glyph.status} label={glyph.label} />
    <span className="rounded-full border border-border px-2 py-0.5 text-xs text-muted-foreground">{sourceLabel(item.source)}</span>
    <span className="min-w-0 grow font-medium [overflow-wrap:anywhere]">{item.title ?? item.item_key}</span>
    <span className={`text-muted-foreground ${dataText}`}>
      {glyph.label}{wt ? ` · ${wt}` : ""}{` · ${age} ago`}
    </span>
    <div className="ml-auto flex flex-wrap items-center gap-1.5">
      {srcHref && <a href={srcHref} target="_blank" rel="noreferrer"
        className={`inline-flex items-center gap-1 rounded-sm border border-border px-2 py-1 text-xs text-muted-foreground hover:text-foreground ${focusRing}`}>
        Source <ExternalLinkIcon aria-hidden className="size-3" />
      </a>}
      {prHref && <a href={prHref} target="_blank" rel="noreferrer"
        className={`inline-flex items-center gap-1 rounded-sm border border-border px-2 py-1 text-xs text-foreground hover:bg-selected ${focusRing}`}>
        Draft PR <ExternalLinkIcon aria-hidden className="size-3" />
      </a>}
      {sessionId && <Button type="button" size="sm" variant="outline"
        onClick={() => openChat(sessionId)}>Open chat</Button>}
    </div>
  </li>;
}

export function PendingEvents({ events, now }: { events: FlowPendingEvent[]; now: number }) {
  return <ul className={rowList} aria-label="Pending events">{events.map((event) => {
    const meta = pendingStatusMeta(event.status);
    return <li key={event.event_key}
      className="flex min-w-0 flex-wrap items-center gap-x-2.5 gap-y-1 px-3 py-2.5">
      <StatusGlyph status={meta.status} label={meta.label} />
      <span className="rounded-full border border-border px-2 py-0.5 text-xs text-muted-foreground">{sourceLabel(event.source)}</span>
      <span className="min-w-0 grow font-medium [overflow-wrap:anywhere]">{event.title || event.item_key}</span>
      <span className={`text-muted-foreground ${dataText}`}>
        {meta.label} · {formatAge(now - event.created_unix_secs)} ago
      </span>
    </li>;
  })}</ul>;
}

export function CompletedEvents({ events, now }: { events: FlowEvent[]; now: number }) {
  return <ul className={rowList} aria-label="Completed events">{events.map((event) => {
    const meta = eventStatusMeta(event.disposition);
    const title = event.title ?? event.item_key ?? event.event_key;
    const statusText = meta.detail ? `${meta.label}: ${meta.detail}` : meta.label;
    return <li key={event.event_key}
      className="flex min-w-0 flex-wrap items-center gap-x-2.5 gap-y-1 px-3 py-2 text-xs">
      <StatusGlyph status={meta.status} label={meta.label} />
      <span className="rounded-full border border-border px-2 py-0.5 text-muted-foreground">{sourceLabel(event.source)}</span>
      <span className="min-w-0 grow text-foreground [overflow-wrap:anywhere]">{title}</span>
      <span className={`text-muted-foreground ${dataText}`}>{statusText}</span>
      <span className="text-muted-foreground tabular-nums">{formatAge(now - event.received_unix_secs)} ago</span>
    </li>;
  })}</ul>;
}
