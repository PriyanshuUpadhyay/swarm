import type { FlowBlockers, FlowChild, FlowEvent, FlowTree } from "../core/flow";
import { Count, PaperclipLink, ReadTime, dataText, focusRing, sectionHead, sourceName } from "./flow-rows";
import { plural } from "./cut-line";

function leadText({ kind, tasks, limit, reason }: FlowTree["lead_result"]) {
  switch (kind) {
    case "working": return "Lead working";
    case "made": return `Made ${plural(tasks, "task")}`;
    case "incomplete": return `Tree incomplete · after ${plural(tasks, "task")}`;
    case "no_task": return reason ? `No task · ${reason}` : "No task";
    case "limit_reached": return `Tree limit reached · ${limit} of ${limit}`;
    default: {
      const unexpected: never = kind;
      throw new Error(`Unknown lead result: ${unexpected}`);
    }
  }
}

export function TaskTree({ tree, blockers, event, openPaperclip }: {
  tree: FlowTree; blockers: FlowBlockers; event?: FlowEvent; openPaperclip?: (href: string) => void;
}) {
  const source = event && sourceName(event.source);

  return <li className="min-w-0 [overflow-wrap:anywhere]">
    <details>
      <summary className={`cursor-pointer px-3 py-2.5 hover:bg-hover ${focusRing}`}>
        <code className={dataText}>{tree.issue_key}</code> <strong>{tree.title}</strong>
        <span className="ml-2 text-muted-foreground">{leadText(tree.lead_result)}</span>
      </summary>

      <section aria-label="Task tree" className="border-t border-border">
        <header className={sectionHead}>
          <Count value={tree.children.length + 1} />
          <span className="text-xs text-muted-foreground">{tree.stale ? "Last saved tree · as of " : "As of "}<ReadTime seconds={tree.read_unix_secs} /></span>
        </header>

        <div className="px-3 pb-2">
          {source && <p className="text-xs text-muted-foreground">From {source}{event?.item_key && ` · ${event.item_key}`}{event?.action && ` · ${event.action}`}{event?.sender && ` by ${event.sender}`}</p>}
          {tree.paperclip_url && <PaperclipLink href={tree.paperclip_url} onOpen={openPaperclip} />}
          {tree.truncated && <p className="text-xs text-muted-foreground">This list is not complete. See the other children in Paperclip.</p>}
          {tree.children.length > 0 && <ul aria-label="Child tasks" className="ml-1 mt-1 divide-y divide-border border-l border-border pl-3">
            {tree.children.map((child) => <Child key={child.issue_id} child={child} blockers={blockers} openPaperclip={openPaperclip} />)}
          </ul>}
        </div>
      </section>
    </details>
  </li>;
}

function Child({ child, blockers, openPaperclip }: {
  child: FlowChild; blockers: FlowBlockers; openPaperclip?: (href: string) => void;
}) {
  const waiting = blockers.blockedBy.get(child.issue_id) ?? [];

  return <li className="py-2">
    <div className="flex flex-wrap items-baseline justify-between gap-x-2">
      <span><code className={dataText}>{child.issue_key}</code> {child.title}</span>
      <span className="text-xs text-muted-foreground">{child.status.replaceAll("_", " ")}</span>
    </div>

    {waiting.length > 0 && <p className="mt-1 text-xs text-muted-foreground">
      Waiting on {waiting.map(({ issue_id, issue_key, status }, i) => <span key={issue_id}>{i > 0 && ", "}
        <span className={blockers.needs.has(issue_id) ? "text-waiting" : undefined}>
          {issue_key}{status === "cancelled" && " · blocker cancelled"}{blockers.needs.has(issue_id) && " · needs you"}
        </span>
      </span>)}
    </p>}

    <div className="flex flex-wrap items-center gap-2 empty:hidden">
      {child.run_id && <a className="text-xs underline" href={`#flow-run-${encodeURIComponent(child.run_id)}`}>Run {child.run_id}</a>}
      {child.paperclip_url && <PaperclipLink href={child.paperclip_url} onOpen={openPaperclip} />}
    </div>
  </li>;
}
