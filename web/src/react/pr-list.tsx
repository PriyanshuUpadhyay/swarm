import { GitPullRequestDraftIcon, GitPullRequestIcon } from "lucide-react";
import { type CSSProperties, type KeyboardEvent, type MouseEvent, type ReactNode, useEffect, useId, useRef, useState } from "react";
import type { PrChoice, PrFact } from "../core/nav";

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
  if (seconds < 60) return `${seconds}s`;
  if (seconds < 3600) return `${Math.floor(seconds / 60)}m`;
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

/** One top-layer list for both anchors. Pointer preview does not move keyboard focus. */
export function PrList({ rows, children, tabIndex }: { rows: Rows | null; children: ReactNode; tabIndex?: number }) {
  const group = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const origin = useRef<HTMLElement | null>(null);
  const preview = useRef(false);
  const timer = useRef<number | undefined>(undefined);
  const [open, setOpen] = useState(false);
  const id = useId();

  const clear = () => window.clearTimeout(timer.current);
  useEffect(() => clear, []);
  const visible = () => !!list.current?.matches(":popover-open");
  const show = (trigger: HTMLElement | null) => {
    clear();
    const pop = list.current;
    const anchor = group.current;
    if (!pop || !anchor || (!trigger && document.querySelector(":popover-open"))) return;
    origin.current = trigger;
    preview.current = !trigger;
    if (!visible()) {
      const box = anchor.getBoundingClientRect();
      const width = Math.min(460, window.innerWidth - 16);
      const below = box.bottom + 290 <= window.innerHeight || box.top < 290;
      Object.assign(pop.style, {
        width: `${width}px`, left: `${Math.max(8, Math.min(box.right - width, window.innerWidth - width - 8))}px`,
        top: below ? `${box.bottom}px` : "auto", bottom: below ? "auto" : `${window.innerHeight - box.top}px`,
        maxHeight: `${Math.max(64, (below ? window.innerHeight - box.bottom : box.top) - 8)}px`,
      });
      pop.showPopover();
      setOpen(true);
    }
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
    e.stopPropagation();
    if (visible() && !preview.current) list.current?.hidePopover();
    else show(e.detail === 0 && document.activeElement instanceof HTMLElement ? document.activeElement : e.currentTarget);
  };
  const n = rows?.length ?? 0;

  return <div className="pr-group" data-multiple={!!rows} ref={group} onKeyDown={key} onMouseEnter={enter} onMouseLeave={leave}>
    {children}
    {rows && <>
    <button type="button" className="pr-more" tabIndex={tabIndex} aria-controls={id} aria-expanded={open} aria-label={`Show ${n} open pull requests`} onClick={click}>+{n - 1}</button>
    <div id={id} className="pr-list" data-testid="pr-list" aria-label={`${n} open pull requests`} role="region" ref={list}
      popover="auto" onToggle={(e) => setOpen(e.newState === "open")} onClick={(e) => e.stopPropagation()} onContextMenuCapture={(e) => e.stopPropagation()}
      style={{ "--pr-rows": Math.min(n, 8) } as CSSProperties}>
      <p>{n} open pull requests</p>
      <ul>
        {rows.map(({ pr, url, stamp }) => {
          const Mark = pr.state === "draft" ? GitPullRequestDraftIcon : GitPullRequestIcon;
          const ci = ["passed", "failed", "pending"].includes(pr.ci) ? pr.ci : "unknown";
          return <li key={url!.href}>
            <a href={url!.href} target="_blank" rel="noopener noreferrer" title={pr.title}>
              <Mark className="pr-list-mark" aria-label={pr.state} />
              <span className="pr-list-number">#{pr.number}</span>
              <span className="pr-list-title">{pr.title}</span>
              <span className="pr-list-ci" data-ci={ci}>CI {ci}</span>
              <time dateTime={pr.updatedAt}>{age(stamp)}</time>
            </a>
          </li>;
        })}
      </ul>
    </div>
    </>}
  </div>;
}
