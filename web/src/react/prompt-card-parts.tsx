import { CircleHelpIcon, LoaderCircleIcon } from "lucide-react";
import type { KeyboardEvent, ReactNode, RefObject, SyntheticEvent } from "react";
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

export function AnswerForm({
  inputRef,
  placeholder,
  value,
  disabled,
  showButton = true,
  buttonLabel = "Send",
  buttonTestId = "prompt-send",
  buttonDisabled = false,
  spinning = false,
  rounded = "lg",
  onChange,
  onSubmit,
}: {
  inputRef?: RefObject<HTMLInputElement | null>;
  placeholder: string;
  value: string;
  disabled: boolean;
  showButton?: boolean;
  buttonLabel?: string;
  buttonTestId?: string;
  buttonDisabled?: boolean;
  spinning?: boolean;
  rounded?: "md" | "lg";
  onChange: (value: string) => void;
  onSubmit: (e: SyntheticEvent<HTMLFormElement>) => void;
}) {
  const radius = rounded === "md" ? "rounded-md" : "rounded-lg";

  return (
    <form className="flex min-w-0 items-center gap-2" onSubmit={onSubmit}>
      <input
        ref={inputRef}
        type="text"
        name="answer"
        autoComplete="off"
        spellCheck={false}
        data-testid="prompt-text"
        aria-label="Your answer"
        placeholder={placeholder}
        value={value}
        disabled={disabled}
        onChange={(e) => onChange(e.target.value)}
        className={cn(
          "min-w-0 flex-1 border border-border bg-background px-2.5 py-1.5 text-sm pointer-coarse:text-[16px] outline-none focus-visible:ring-1 focus-visible:ring-ring disabled:opacity-60",
          radius,
        )}
      />
      {showButton && (
        <button
          type="submit"
          data-testid={buttonTestId}
          disabled={disabled || buttonDisabled}
          className={cn(
            "flex items-center gap-1.5 border border-border bg-background text-sm hover:bg-hover",
            rounded === "md" ? "rounded-md px-2.5 py-1.5 disabled:opacity-60" : "h-8 rounded-lg px-3 font-medium disabled:opacity-50",
          )}
        >
          {buttonLabel}
          {spinning && <LoaderCircleIcon className="size-3.5 animate-spin motion-reduce:animate-none" />}
        </button>
      )}
    </form>
  );
}
