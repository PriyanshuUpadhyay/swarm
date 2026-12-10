import { ExternalLinkIcon, TriangleAlertIcon } from "lucide-react";
import type { ReactNode } from "react";
import { Button } from "../components/ui/button";
import { formatAge } from "../core/age";
import { safeUrl } from "../core/changes";
import { flowCount, shortWorkspace, sourceLabel, type FlowEvent, type FlowItem, type FlowItemStatus } from "../core/flow";
import { StatusGlyph, type Status } from "./status";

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

const ITEM_GLYPHS: Record<FlowItemStatus, { status: Status; label: string }> = {
  starting: { status: "working", label: "Starting" },
  open: { status: "working", label: "Running" },
  waiting: { status: "blocked", label: "Needs input" },
  replied: { status: "done", label: "Delivered" },
  done: { status: "done", label: "Done" },
  skipped: { status: "done", label: "Skipped" },
  start_failed: { status: "error", label: "start failed" },
  delivery_failed: { status: "error", label: "delivery failed" },
  missing: { status: "error", label: "missing" },
  ended_empty: { status: "error", label: "ended empty" },
};

const ITEM_GLYPH_MAP: ReadonlyMap<string, { status: Status; label: string }> = new Map(Object.entries(ITEM_GLYPHS));

function itemGlyph(status: FlowItem["status"]): { status: Status; label: string } {
  return ITEM_GLYPH_MAP.get(status) ?? { status: "idle", label: status };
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

export function Events({ events, now }: { events: FlowEvent[]; now: number }) {
  return <ul className={rowList} aria-label="Last 20 events">{events.map((event) => <li key={event.event_key}
    className="flex min-w-0 flex-wrap items-center gap-x-2.5 gap-y-1 px-3 py-2 text-xs">
    <span className="rounded-full border border-border px-2 py-0.5 text-muted-foreground">{sourceLabel(event.source)}</span>
    <span className={dataText}>{event.disposition}</span>
    <span className={`min-w-0 grow text-muted-foreground ${dataText}`}>{event.item_key ?? event.event_key}</span>
    <span className="text-muted-foreground tabular-nums">{formatAge(now - event.received_unix_secs)} ago</span>
  </li>)}</ul>;
}
