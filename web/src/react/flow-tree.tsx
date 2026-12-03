import type { FlowBlockers, FlowChild, FlowEvent, FlowTree } from "../core/flow";
import { Count, PaperclipLink, ReadTime, dataText, panel, sectionHead, sourceName } from "./flow-rows";
import { plural } from "./cut-line";

export function leadText({ kind, tasks, limit, reason }: FlowTree["lead_result"]) {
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

export function TaskTree({ tree, blockers, event, stale }: {
  tree: FlowTree; blockers: FlowBlockers; event?: FlowEvent; stale: boolean;
}) {
  const source = event && sourceName(event.source);
  return <section className={`mt-3 ${panel}`} aria-label="Task tree">
    <header className={sectionHead}>
      <h3 className="font-semibold">Task tree</h3><Count value={tree.children.length + 1} />
      <span className="text-xs text-muted-foreground">{stale ? "Last saved tree · as of " : "As of "}<ReadTime seconds={tree.read_unix_secs} /></span>
    </header>
    <div className="border-t border-border px-3 py-2">
      <p><code className={dataText}>{tree.issue_key}</code> <strong>{tree.title}</strong></p>
      {source && <p className="text-xs text-muted-foreground">From {source}{event?.item_key && ` · ${event.item_key}`}{event?.action && ` · ${event.action}`}{event?.sender && ` by ${event.sender}`}</p>}
      {tree.paperclip_url && <PaperclipLink href={tree.paperclip_url} />}
      {tree.children.length > 0 && <ul aria-label="Child tasks" className="ml-1 mt-1 divide-y divide-border border-l border-border pl-3">
        {tree.children.map((child) => <Child key={child.issue_id} child={child} blockers={blockers} />)}
      </ul>}
    </div>
  </section>;
}

function Child({ child, blockers }: { child: FlowChild; blockers: FlowBlockers }) {
  const waiting = blockers.blockedBy.get(child.issue_id) ?? [];

  return <li className="py-2">
    <div className="flex flex-wrap items-baseline justify-between gap-x-2">
      <span><code className={dataText}>{child.issue_key}</code> {child.title}</span>
      <span className="text-xs text-muted-foreground">{child.status.replaceAll("_", " ")}</span>
    </div>
    {waiting.length > 0 && <p className="mt-1 text-xs text-muted-foreground">
      Waiting on {waiting.map((id, i) => <span key={id}>{i > 0 && ", "}
        <span className={blockers.needs.has(id) ? "text-waiting" : undefined}>
          {blockers.keys.get(id) ?? id}{blockers.needs.has(id) && " · needs you"}
        </span>
      </span>)}
    </p>}
    <div className="flex flex-wrap items-center gap-2 empty:hidden">
      {child.run_id && <a className="text-xs underline" href={`#flow-run-${encodeURIComponent(child.run_id)}`}>Run {child.run_id}</a>}
      {child.paperclip_url && <PaperclipLink href={child.paperclip_url} />}
    </div>
  </li>;
}
