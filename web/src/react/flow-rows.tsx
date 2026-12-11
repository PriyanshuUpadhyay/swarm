import { ChevronDownIcon, ChevronUpIcon, TriangleAlertIcon } from "lucide-react";
import type { ReactNode } from "react";
import { flowCount, type StatusBoxSummary, type StatusBoxTone } from "../core/flow";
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

type StatusBoxProps = StatusBoxSummary & {
  label: string;
  onClick?: () => void;
  expanded?: boolean;
  controls?: string;
};

export function FlowViewSwitch({
  mode,
  onSelectList,
  onSelectCanvas,
}: {
  mode: "list" | "canvas";
  onSelectList?: () => void;
  onSelectCanvas?: () => void;
}) {
  return (
    <div className="flex items-center gap-0.5 rounded-lg border border-border bg-surface p-0.5" role="group" aria-label="Flow view mode">
      {mode === "list" ? (
        <span className="flex h-6 items-center rounded-md bg-selected px-2 text-xs font-medium text-foreground">List</span>
      ) : (
        <button type="button" onClick={onSelectList}
          className={`h-6 rounded-md px-2 text-xs font-medium text-muted-foreground hover:text-foreground ${focusRing}`}>
          List
        </button>
      )}
      {mode === "canvas" ? (
        <span className="flex h-6 items-center rounded-md bg-selected px-2 text-xs font-medium text-foreground">Canvas</span>
      ) : (
        <button type="button" onClick={onSelectCanvas}
          className={`h-6 rounded-md px-2 text-xs font-medium text-muted-foreground hover:text-foreground ${focusRing}`}>
          Canvas
        </button>
      )}
    </div>
  );
}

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
