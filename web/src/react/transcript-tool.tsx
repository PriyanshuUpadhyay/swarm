// Tool cards, shell runs, and their status glyphs.
import { CheckIcon, CircleHelpIcon, CircleStopIcon, XIcon } from "lucide-react";
import { createContext, useContext } from "react";
import type { ToolState } from "../core/api";
import { duration, liveTime, showsDiff } from "../core/transcript";
import { Glyph } from "./glyph";
import { useSecond } from "./clock";
import { DiffView, OutputBox, ShownDiff, plural } from "./transcript-output";
import type { Ctx } from "./transcript-row";

/** False while the chat's agent does not work: its turn ended, it waits for the owner, or its pane is
 *  gone. A waiting tool then shows a still mark and no clock, because motion means an agent works
 *  (docs/design/foundations.md). A pane with no composer takes the value from around it. */
export const AgentLive = createContext(true);

export function StatusGlyph({ state }: { state: ToolState }) {
  const live = useContext(AgentLive);
  const label = STATE_LABEL[state];
  const cls = "glyph-slot";
  switch (state) {
    case "waiting":
      // A tool that cannot move on is in an unknown state, which DESIGN shows unlit (components.md).
      return <Glyph form={live ? "working" : "unlit"} size={12} label={label} className={cls} />;
    case "finished":
      return <CheckIcon aria-label={label} className={`${cls} text-done`} />;
    case "failed":
      return <XIcon aria-label={label} className={`${cls} text-failed`} />;
    case "interrupted":
      return <CircleStopIcon aria-label={label} className={`${cls} text-waiting`} />;
    default:
      return <CircleHelpIcon aria-label={label} className={`${cls} text-muted-foreground`} />;
  }
}

const STATE_LABEL: Record<ToolState, string> = {
  waiting: "Waiting for result",
  finished: "Finished",
  failed: "Failed",
  interrupted: "Interrupted",
  unreported: "No result",
};

/** The time a running tool has taken; only this span re-renders each second. */
function LiveTime({ startedAt }: { startedAt: string }) {
  const time = liveTime(startedAt, useSecond());
  return time ? <span className="num text-xs text-muted-foreground" data-testid="tool-live-time">{time}</span> : null;
}

function ToolCard({ app, line, full }: Ctx) {
  const agentLive = useContext(AgentLive);
  const t = line.row.tool!;
  const counts = t.diffs?.length ? t.diffs.reduce((a, d) => [a[0] + d.added, a[1] + d.removed], [0, 0]) : null;
  const result = [t.exit_code !== undefined ? `exit ${t.exit_code}` : "", t.duration_seconds !== undefined ? duration(t.duration_seconds) : ""].filter(Boolean).join(" · ");
  return (
    <div className={`card${line.open ? " open" : ""}`} data-testid="tool-card" data-state={t.state}>
      <button type="button" className="card-head" aria-expanded={line.open} onClick={() => app.toggleLine(line)}>
        <StatusGlyph state={t.state} />
        <span className="shrink-0 font-semibold">{t.name}</span>
        <span className="min-w-0 flex-1 truncate text-left text-muted-foreground">{t.header_title}</span>
        {counts && (
          <span className="font-mono text-xs">
            <span className="text-done">+{counts[0]}</span> <span className="text-failed">−{counts[1]}</span>
          </span>
        )}
        {agentLive && !result && t.started_at && <LiveTime startedAt={t.started_at} />}
        {result && <span className={`num text-xs ${t.state === "failed" ? "text-failed" : "text-muted-foreground"}`}>{result}</span>}
      </button>
      {line.preview && (
        <div className="card-preview card-indent" data-testid="tool-preview">
          {line.preview.split("\n").map((text, i) => <div key={i}>{text}</div>)}
        </div>
      )}
      {t.skill_body && (
        <details className="card-indent text-xs">
          <summary className="cursor-default text-muted-foreground">Body</summary>
          <pre className="plain">{t.skill_body.text}</pre>
        </details>
      )}
      {line.open && t.output && showsDiff(line.row) ? (
        <div className="card-body card-indent">
          <ShownDiff app={app} entry={line.row.patch?.[t.output.id]} preview={t.output} full={full} />
        </div>
      ) : line.open && (
        <div className="card-body card-indent">
          {t.command && <pre className="plain">{t.command}</pre>}
          {t.path && <div className="font-mono text-xs break-all">{t.path}</div>}
          {t.output ? (
            <OutputBox app={app} entry={line.row.patch?.[t.output.id]} preview={t.output} full={full} title="Output" />
          ) : (
            <div className="text-muted-foreground">{t.state === "waiting" ? "Waiting for tool result." : "No tool result was recorded."}</div>
          )}
          {t.diffs?.map((d) => <DiffView key={d.id} app={app} entry={line.row.patch?.[d.id]} diff={d} full={full} />)}
        </div>
      )}
    </div>
  );
}

function ShellRow({ app, line, full }: Ctx) {
  const run = line.row.shell!;
  const note = run.exit_code !== undefined ? `exit ${run.exit_code}` : !run.output.text ? "no output" : `${plural(run.output.full_lines || 1, "line")}`;
  return (
    <div className="grid gap-1">
      {run.command && (
        <div className="flex items-center gap-2">
          {run.exit_code !== undefined ? <StatusGlyph state={run.exit_code === 0 ? "finished" : "failed"} /> : <span className="glyph-slot font-mono text-muted-foreground">$</span>}
          <span className="min-w-0 flex-1 font-mono break-all">{run.command}</span>
          <span className={`num text-xs ${run.exit_code === undefined ? "text-muted-foreground" : run.exit_code === 0 ? "text-done" : "text-failed"}`}>{note}</span>
        </div>
      )}
      {run.output.text && (
        <div className="card-indent">
          <OutputBox app={app} entry={line.row.patch?.[run.output.id]} preview={run.output} full={full} title="Output" />
        </div>
      )}
    </div>
  );
}

export { ShellRow, ToolCard };
