import { AlarmClockIcon, ChevronRightIcon, ExternalLinkIcon, TriangleAlertIcon } from "lucide-react";
import type { ReactNode } from "react";
import { Button } from "../components/ui/button";
import { formatAge } from "../core/age";
import { flowCount, isOpenNeed, needActions, type FlowEvent, type FlowNeed, type FlowNotices, type FlowRun, type FlowRunState, type NeedAction } from "../core/flow";
import { copyText } from "./copy";
import { plural } from "./cut-line";
import { StatusGlyph, type Status } from "./status";

export const focusRing = "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring";
export const dataText = "font-mono text-xs [overflow-wrap:anywhere]";
export const sectionHead = "flex flex-wrap items-center gap-2 px-3 py-2.5";
export const rowList = "divide-y divide-border border-t border-border";
const rowBody = "min-w-0 px-3 py-2.5 [overflow-wrap:anywhere]";
export const panel = "min-w-0 rounded-lg border border-border";

export const sourceName = (name: string) => name === "linear" ? "Linear" : name === "slack" ? "Slack" : words(name);
function words(value: string) {
  return value.charAt(0).toUpperCase() + value.slice(1).replaceAll("_", " ");
}

export function Count({ value }: { value: number }) {
  return <span className="inline-block rounded-full bg-selected px-1.5 text-xs tabular-nums text-muted-foreground">{flowCount(value)}</span>;
}

export function SectionNote({ children }: { children: ReactNode }) {
  return <p className="border-t border-border px-3 py-2.5 text-muted-foreground">{children}</p>;
}

function Notice({ children, failed = false }: { children: ReactNode; failed?: boolean }) {
  return <div className={`flex min-w-0 items-start gap-2 rounded-lg border bg-surface px-3 py-2 [overflow-wrap:anywhere] ${failed ? "border-failed/35" : "border-border"}`}>
    <TriangleAlertIcon aria-hidden className={`mt-0.5 size-4 shrink-0 ${failed ? "text-failed" : "text-waiting"}`} />
    <div className="min-w-0">{children}</div>
  </div>;
}

// The age always has its own line, so a longer value does not move the rows below.
const noticeAge = "block whitespace-nowrap text-muted-foreground";

export function ReadTime({ seconds }: { seconds: number }) {
  const read = new Date(seconds * 1_000);
  return <time dateTime={read.toISOString()}>{read.toLocaleString()}</time>;
}

type Banner = { key: string; title: string; detail?: ReactNode; failed?: boolean };

function flowBanners(notices: FlowNotices | null, readError: boolean, busy: boolean, turnOn: (trigger: HTMLButtonElement) => void): Banner[] {
  if (!notices) return readError ? [{ key: "load", title: "Could not load Flow." }] : [];

  const { now, layout: { noConfig, local, missingRuns, missingTrees, stopped, late, down } } = notices;
  const banners: Banner[] = [];
  if (readError) banners.push({ key: "refresh", title: "Could not refresh Flow. Showing the last read." });
  if (noConfig) banners.push({ key: "config", title: "Flow is not set up yet." });
  if (local.length > 0) banners.push({ key: "local", title: `Could not read: ${local.map((part) => part === "stopped" ? "stop state" : part).join(", ")}.` });
  if (missingRuns) banners.push({ key: "runs", title: "Some runs are unavailable. The readable runs are shown below." });
  if (missingTrees.length > 0) banners.push({ key: "trees", title: "Could not read some task trees." });

  if (stopped) banners.push({ key: "stopped", title: "Flow is stopped", detail: <>
    <span className={noticeAge}>{formatAge(now - stopped.ageSince)} ago</span>
    {stopped.ignored !== null && <p>{plural(stopped.ignored, "event")} ignored while stopped.</p>}
    <p>{stopped.paperclipPaused ? "Paperclip may be paused." : "No Paperclip pause was sent."}</p>
    <Button type="button" size="sm" variant="outline" className="mt-2" disabled={busy}
      onClick={(event) => turnOn(event.currentTarget)}>Turn on flow…</Button>
  </> });
  if (late) banners.push({
    key: "late", title: late.state === "stale" ? "Watchdog check is late" : "Watchdog check is missing",
    detail: late.ageSince !== null && <span className={noticeAge}>Last check {formatAge(now - late.ageSince)} ago</span>,
  });

  for (const { name, state, ageSince, error } of down) banners.push({
    key: `source:${name}`, title: `${sourceName(name)} ${state === "down" ? "is down" : "refused the token"}`, failed: true,
    detail: <>
      {ageSince !== null && <span className={noticeAge}>{formatAge(now - ageSince)} ago</span>}
      {error && <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1">
        <span className={dataText}>{error}</span>
        <Button size="sm" variant="outline" onClick={() => void copyText(error, "last error")}>Copy last error</Button>
      </div>}
    </>,
  });
  return banners;
}

export function Notices({ notices, readError, busy, turnOn }: {
  notices: FlowNotices | null; readError: boolean; busy: boolean;
  turnOn: (trigger: HTMLButtonElement) => void;
}) {
  const banners = flowBanners(notices, readError, busy, turnOn);
  const sources = notices?.layout.sources ?? [];
  const paperclip = notices?.layout.paperclip;
  const health = paperclip && {
    ok: "Paperclip answers", down: "Paperclip does not answer", refused: "Paperclip refused the read",
    no_data: "Paperclip · No data yet", not_set_up: "Paperclip is not set up",
    misconfigured: "Paperclip setup needs attention",
  }[paperclip.state];
  const paperclipFailed = paperclip?.state === "down" || paperclip?.state === "refused" || paperclip?.state === "misconfigured";

  return <>
    {/* Keep the region mounted and leave out ages that change every poll. */}
    <div role="status" aria-atomic="false" className="sr-only">
      {banners.map(({ key, title }) => <span key={key}>{title}</span>)}
      {paperclipFailed && <span>{health}</span>}
    </div>

    <div className="grid gap-4 empty:hidden">
      {banners.map(({ key, title, detail, failed }) => <Notice key={key} failed={failed}>
        {detail !== undefined ? <strong className={failed ? "text-failed" : undefined}>{title}</strong> : title}
        {detail}
      </Notice>)}

      {paperclip && <div className="text-xs text-muted-foreground">
        <p><span className={paperclipFailed ? "text-failed" : undefined}>{health}</span></p>
        {paperclip.error && <p>{paperclip.error}</p>}
        {paperclip.ageSince !== null && <p className={noticeAge}>Last good read <ReadTime seconds={paperclip.ageSince} /></p>}
      </div>}

      {sources.length > 0 && <ul className="flex min-w-0 flex-wrap gap-2" aria-label="Sources">
        {sources.map((source) => <li key={source.name} className="rounded-full border border-border px-2 py-0.5 text-xs text-muted-foreground [overflow-wrap:anywhere]">
          {sourceName(source.name)} · {words(source.state)}
        </li>)}
      </ul>}
    </div>
  </>;
}

export function NeedRow({ need, run, now, busy, waits, setHandled, act, openPaperclip }: {
  need: FlowNeed; run?: FlowRun; now: number; busy: string | null; waits?: number;
  setHandled: (need: FlowNeed, handled: boolean) => Promise<void>;
  act: (action: NeedAction, need: FlowNeed, trigger: HTMLButtonElement) => void;
  openPaperclip?: (href: string) => void;
}) {
  const open = isOpenNeed(need);
  const actions = needActions(need, run);
  const keepWorking = open && need.kind === "source_closed" && !need.stop_claimed;
  const link = run?.paperclip_url;
  const button = (action: NeedAction, label: string, failed = false) => actions.includes(action) &&
    <Button key={action} variant="outline" size="sm" className={`aria-disabled:opacity-50 ${failed ? "text-failed hover:text-failed" : ""}`}
      aria-disabled={busy !== null} data-flow-need-action
      onClick={(event) => { if (busy === null) act(action, need, event.currentTarget); }}>{label}</Button>;

  return <li className={rowBody}>
    <div className="flex flex-wrap items-center gap-x-2 gap-y-0.5">
      <StatusGlyph status={open ? "blocked" : "ended"} label={open ? "Needs you" : "Handled"} />
      <span className={`text-muted-foreground ${dataText}`}>{need.issue_key ?? need.run_id}</span>
      {run?.issue_title && <span className="font-medium">{run.issue_title}</span>}
      <span className="ml-auto text-xs text-muted-foreground">{formatAge(now - need.at_unix_secs)}</span>
    </div>
    <p className="mt-1">
      <span className="text-muted-foreground">{need.kind === "tree_limit" ? "Tree limit reached" : need.kind === "ask_first" ? "Asks first" : words(need.kind)}</span>
      {need.cause && ` · ${need.cause}`}
      {open && !!waits && <span className="text-waiting"> · {plural(waits, "task")} {waits === 1 ? "waits" : "wait"} on this</span>}
    </p>
    {need.command_result && <p className={`mt-1 text-muted-foreground ${dataText}`}>Command: {need.command_result}</p>}
    {need.newer_run_id && <p className="mt-1 text-muted-foreground">Replaced by <code className={dataText}>{need.newer_run_id}</code></p>}
    {need.restarted_issue_key && <p className="mt-1 text-muted-foreground">Started again as <code className={dataText}>{need.restarted_issue_key}</code></p>}
    {open && need.kind === "ask_first" && need.deadline_unix_secs != null && <p className="mt-1 text-xs text-muted-foreground">
      {need.deadline_unix_secs > now ? `Declined in ${formatAge(need.deadline_unix_secs - now)} without an answer` : "Past its deadline; Flow declines it at the next check"}
    </p>}
    {open && need.push?.state === "failed" && <p className={`mt-1 text-failed ${dataText}`}>Push answer failed: {need.push.error ?? "no error text"}</p>}
    <div className="mt-2 flex flex-wrap items-center gap-2 empty:hidden">
      {open && need.kind === "wake_unknown" && need.resolving && <span role="status" className="text-muted-foreground">Resolving…</span>}
      {open && need.push?.state === "pushing" && <span role="status" className="text-muted-foreground">Pushing…</span>}
      {button("resolve", "Resolve")}
      {button("stop-run", "Stop…", true)}
      {button("ask-approve", busy === "ask" ? "Saving…" : "Approve")}
      {button("ask-decline", "Decline…", true)}
      {button("approve-push", "Approve push…")}
      {button("refuse-push", "Refuse push…", true)}
      {button("start-again", "Start again…")}
      {actions.includes("handled") && <Button variant="outline" size="sm" className="aria-disabled:opacity-50"
        aria-disabled={busy !== null} data-flow-need-action onClick={() => void setHandled(need, open)}>
        {busy === need.id ? "Saving…" : keepWorking ? "Keep working" : open ? "Mark as handled" : "Undo"}
      </Button>}
      {link && <PaperclipLink href={link} onOpen={openPaperclip} />}
    </div>
  </li>;
}

export function PaperclipLink({ href, onOpen }: { href: string; onOpen?: (href: string) => void }) {
  if (onOpen) {
    return <Button type="button" variant="ghost" size="sm" onClick={() => onOpen(href)}>Open in Paperclip</Button>;
  }
  return <Button asChild variant="ghost" size="sm"><a href={href} target="_blank" rel="noopener noreferrer">
    <ExternalLinkIcon aria-hidden />Open in Paperclip
  </a></Button>;
}

export function RunRow({ run, need, now, events, openPaperclip }: {
  run: FlowRun; need?: FlowNeed; now: number; events: FlowEvent[]; openPaperclip?: (href: string) => void;
}) {
  const needsYou = need !== undefined && isOpenNeed(need);
  const presentation: Record<FlowRunState, { glyph: Status; label: string }> = {
    working: { glyph: "working", label: "Working" }, done: { glyph: "done", label: "Done" },
    blocked: needsYou ? { glyph: "blocked", label: "Needs you" } : { glyph: "error", label: "Failed" },
    stopped: { glyph: "ended", label: "Stopped" }, not_started: { glyph: "ended", label: "Not started" },
  };
  const state = Object.hasOwn(presentation, run.state) ? presentation[run.state as FlowRunState] : null;
  const link = run.paperclip_url;

  const facts = [["Run", run.run_id], ["Repo", run.repo], ["Base", run.base_branch], ["Project ID", run.project_id], ["Workspace", run.workspace],
    ["Command", run.settled?.command_result], ["Publish", run.settled?.publish_result], ["Exit code", run.settled?.exit_code]] as const;

  return <li id={`flow-run-${run.run_id}`} className={rowBody}>
    <details className="group">
      <summary className={`list-none cursor-pointer rounded-sm hover:bg-hover [&::-webkit-details-marker]:hidden ${focusRing}`}>
        <span className="flex items-start gap-2">
          <span className="min-w-0 grow">
            <span className="flex flex-wrap items-center gap-x-2">
              {state && <StatusGlyph status={state.glyph} label={state.label} />}
              {run.issue_key && <span className={`text-muted-foreground ${dataText}`}>{run.issue_key}</span>}
              <span className="font-medium">{run.issue_title ?? (run.issue_key ? "Untitled issue" : run.run_id)}</span>
            </span>

            <span className="mt-1 flex flex-wrap items-center gap-x-2 text-xs text-muted-foreground">
              <span>{state?.label ?? words(run.state)}</span>
              <span>{formatAge(now - (run.settled?.at_unix_secs ?? run.start_unix_secs))}</span>
              {run.deadline_unix_secs !== null && run.state === "working" && <span className="inline-flex items-center gap-1">
                <AlarmClockIcon className="size-3" aria-hidden />{now >= run.deadline_unix_secs ? "Past deadline" : `${formatAge(run.deadline_unix_secs - now)} left`}
              </span>}
            </span>
            {run.settled?.cause && <span className="mt-1 block">{run.settled.cause}</span>}
            {need?.newer_run_id && <span className="mt-1 block text-muted-foreground">Replaced by <code className={dataText}>{need.newer_run_id}</code></span>}
          </span>
          <ChevronRightIcon className="mt-0.5 size-4 shrink-0 text-muted-foreground group-open:rotate-90" aria-hidden />
        </span>
      </summary>

      <dl className="mt-2 grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1 text-xs">
        {facts.flatMap(([label, value]) => value == null || value === "" ? [] : [
          <dt key={`${label}-label`} className="text-muted-foreground">{label}</dt>, <dd key={label} className={dataText}>{value}</dd>,
        ])}
      </dl>
      {link && <div className="mt-2"><PaperclipLink href={link} onOpen={openPaperclip} /></div>}
      {events.length > 0 && <div className="mt-2"><p className="py-1 text-xs text-muted-foreground">Events for this issue</p><Events events={events} now={now} /></div>}
    </details>
  </li>;
}

export function Events({ events, now }: { events: FlowEvent[]; now: number }) {
  return <ul className={rowList}>{events.map((event, index) => {
    const item = event.item_key?.startsWith("slack:") ? event.item_key.slice(6).split("/") : null;
    const source = item?.length === 3 ? `Slack channel ${item[1]} · thread ${item[2]}` : sourceName(event.source);
    return <li key={`${event.source}:${event.delivery_id ?? `${event.at_unix_secs}:${index}`}`} className={rowBody}>
      <p><strong>{source}</strong> · {words(event.result)} <span className="ml-1 text-xs text-muted-foreground">{formatAge(now - event.at_unix_secs)}</span></p>
      <p className="mt-1 text-xs text-muted-foreground">{[event.action && words(event.action), event.sender, event.verified ? "Verified" : "Not verified", event.filter && `Filter: ${event.filter}`, event.duplicate && "Duplicate"].filter(Boolean).join(" · ")}</p>
      {event.error && <p className={`mt-1 ${dataText}`}>{event.error}</p>}
    </li>;
  })}</ul>;
}
