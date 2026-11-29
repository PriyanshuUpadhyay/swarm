import { CheckIcon, XIcon } from "lucide-react";
import { type CSSProperties, type KeyboardEvent, type MouseEvent, type ReactNode, useCallback, useId, useRef, useState } from "react";
import type { PrChoice, PrFact } from "../core/nav";

export function popoverAnchorName(kind: string, id: string): string {
  // React IDs can contain characters that are not part of a CSS identifier.
  return `--${kind}-${id.replace(/[^a-zA-Z0-9_-]/g, "")}`;
}

export function prUrl(pr: PrFact): URL | null {
  if (!pr || !Number.isSafeInteger(pr.number) || pr.number < 1) return null;
  if (!["open", "draft", "merged"].includes(pr.state)) return null;
  const url = typeof pr.url === "string" && URL.canParse(pr.url) ? new URL(pr.url) : null;
  if (!url || url.origin !== "https://github.com" || url.username || url.password || url.search || url.hash ||
    !/^\/[\w.-]+\/[\w.-]+\/pull\/\d+$/.test(url.pathname) || !url.pathname.endsWith(`/pull/${pr.number}`)) return null;
  return url;
}

function age(stamp: number) {
  const seconds = Math.floor(Math.max(0, Date.now() - stamp) / 1000);
  if (seconds < 60) return `${seconds} sec`;
  if (seconds < 3600) return `${Math.floor(seconds / 60)} min`;
  if (seconds < 86400) return `${Math.floor(seconds / 3600)}h`;
  return `${Math.floor(seconds / 86400)}d`;
}

export function openPrChoices(primary: URL, choices: PrChoice[] | null | undefined) {
  if (!Array.isArray(choices) || choices.length < 2) return null;
  const rows = choices.map((pr) => ({ pr, url: prUrl(pr), stamp: Date.parse(pr?.updatedAt) }));
  if (rows[0].url?.href !== primary.href || rows.some(({ pr, url, stamp }) =>
    !url || pr.state === "merged" || typeof pr.title !== "string" || !pr.title.trim() || !Number.isFinite(stamp))) return null;
  return rows;
}

type Rows = NonNullable<ReturnType<typeof openPrChoices>>;

export function PrCiMark({ ci }: { ci?: PrFact["ci"] }) {
  if (ci === "passed") return <CheckIcon className="pr-ci text-done" aria-hidden />;
  if (ci === "failed") return <XIcon className="pr-ci text-failed" aria-hidden />;
  return ci === "pending" ? <span className="pr-ci pr-pending" aria-hidden /> : null;
}

/** One top-layer list for both anchors. Pointer preview does not move keyboard focus. */
export function PrList({ rows, branch, children, tabIndex }: { rows: Rows | null; branch?: string | null; children: ReactNode; tabIndex?: number }) {
  const list = useRef<HTMLDivElement>(null);
  const origin = useRef<HTMLElement | null>(null);
  const preview = useRef(false);
  const timer = useRef<number | undefined>(undefined);
  const [open, setOpen] = useState(false);
  const id = useId();
  const anchor = popoverAnchorName("pr", id);

  const clear = useCallback(() => window.clearTimeout(timer.current), []);
  const attach = useCallback((el: HTMLDivElement | null) => {
    list.current = el;
    if (!el) return;

    // Removing an open popover does not send a toggle event.
    return () => {
      clear();
      list.current = null;
      origin.current = null;
      preview.current = false;
      setOpen(false);
    };
  }, [clear]);

  const visible = () => !!list.current?.matches(":popover-open");
  const show = (trigger: HTMLElement | null) => {
    clear();
    const pop = list.current;
    if (!pop || (!trigger && document.querySelector(":popover-open"))) return;
    origin.current = trigger;
    preview.current = !trigger;
    if (!visible()) pop.showPopover();
    if (trigger) pop.querySelector("a")?.focus();
  };

  const enter = () => {
    clear();
    if (rows && !visible()) timer.current = window.setTimeout(() => show(null), 300);
  };

  const leave = () => {
    clear();
    if (preview.current) timer.current = window.setTimeout(() => list.current?.hidePopover(), 160);
  };

  const key = (e: KeyboardEvent<HTMLElement>) => {
    if (rows && e.key === "ArrowDown" && !e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey && (e.target as Element).closest("a.pr-chip")) {
      e.preventDefault();
      e.stopPropagation();
      show(e.target as HTMLElement);
    }
    if (e.key === "Escape" && visible()) {
      e.preventDefault();
      e.stopPropagation();
      list.current?.hidePopover();
      origin.current?.focus();
    }
  };

  const click = (e: MouseEvent<HTMLButtonElement>) => {
    // The native target keeps light dismiss from closing the list before this click.
    e.preventDefault();
    e.stopPropagation();
    if (visible() && !preview.current) list.current?.hidePopover();
    else show(e.detail === 0 && document.activeElement instanceof HTMLElement ? document.activeElement : e.currentTarget);
  };

  const n = rows?.length ?? 0;

  return <div className="pr-group" data-multiple={!!rows} style={{ anchorName: anchor } as CSSProperties} onKeyDown={key} onMouseEnter={enter} onMouseLeave={leave}>
    {children}
    {rows && <>
    <button type="button" className="pr-more" tabIndex={tabIndex} popoverTarget={id} aria-controls={id}
      aria-expanded={open} aria-label={`Show ${n} open pull requests`} onClick={click}>+{n - 1}</button>

    <div id={id} className="pr-list" data-testid="pr-list" aria-label={`${n} open pull requests`} role="region" ref={attach}
      popover="auto" onToggle={(e) => setOpen(e.newState === "open")} onClick={(e) => e.stopPropagation()} onContextMenuCapture={(e) => e.stopPropagation()}
      style={{ positionAnchor: anchor } as CSSProperties}>
      <p>{n} open pull requests{branch && <> · <span className="font-mono">{branch}</span></>}</p>
      <ul>
        {rows.map(({ pr, url, stamp }) => {
          const draft = pr.state === "draft";
          const ci = ["passed", "failed", "pending"].includes(pr.ci) ? pr.ci : "unknown";
          return <li key={url!.href}>
            <a href={url!.href} target="_blank" rel="noopener noreferrer" title={pr.title}>
              <span className="pr-list-mark"><PrCiMark ci={ci} /></span>
              <span className="pr-list-number" data-draft={draft || undefined}>#{pr.number}{draft && " draft"}</span>
              <span className="pr-list-title">{pr.title}</span>
              <span className="pr-list-detail">CI {ci} · <time dateTime={pr.updatedAt}>{age(stamp)}</time></span>
            </a>
          </li>;
        })}
      </ul>
    </div>
    </>}
  </div>;
}
