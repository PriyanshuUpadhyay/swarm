import { CircleHelpIcon } from "lucide-react";
import type { KeyboardEvent, ReactNode } from "react";
import { Kbd } from "../components/ui/kbd";
import { cn } from "../lib/utils";

/** Zero-based choice index when `e` is an unmodified 1-9 key outside text inputs, else -1. */
export function digitKeyIndex(e: KeyboardEvent, count: number): number {
  if (e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return -1;
  if (e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement) return -1;
  if (!/^[1-9]$/.test(e.key)) return -1;
  const i = Number(e.key) - 1;
  return i < count ? i : -1;
}

export function ChoiceBadge({ index }: { index: number }) {
  if (index < 9) return <Kbd>{index + 1}</Kbd>;
  return <span className="min-w-5 text-center font-mono text-muted-foreground tabular-nums">{index + 1}</span>;
}

export function PromptCardHeader({
  who,
  muted,
  trailing,
  showColumn,
}: {
  who: string | null;
  muted?: boolean;
  trailing?: ReactNode;
  showColumn?: () => void;
}) {
  return (
    <div className={cn("flex items-center gap-1.5 text-xs font-semibold", muted ? "text-muted-foreground" : "text-waiting")}>
      {muted ? <span className="mx-0.5 size-2 shrink-0 rounded-full bg-waiting" aria-hidden /> : <CircleHelpIcon className="size-3.5 shrink-0" />}
      <span className="flex-1">{who ?? "The chair"} is waiting for you</span>
      {trailing}
      {showColumn && (
        <button type="button" className="t-link font-normal" onClick={showColumn}>
          Show column
        </button>
      )}
    </div>
  );
}
