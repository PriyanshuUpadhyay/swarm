import { useCallback, useEffect, useState } from "react";
import { Button } from "../components/ui/button";
import { formatAge } from "../core/age";
import type { SetupRow } from "../core/flow";
import type { FlowFeed } from "../core/flow-feed";
import { Count, dataText, focusRing, panel, rowList, sectionHead, SectionNote } from "./flow-rows";
import { SetupDialog } from "./flow-setup-dialog";
import { StatusGlyph, type Status } from "./status";

const ROW_NAMES: Record<string, string> = {
  paperclip: "Paperclip", company: "Company and project", routine: "Agent and routine", proxy: "flow-proxy",
  jobs: "Background jobs", keys: "Paperclip keys", box: "Agent box", agent_user: "Agent user",
  accounts: "Accounts", slack: "Slack", linear: "Linear", edge: "Cloudflare edge",
};

const GLYPH: Record<SetupRow["state"], { status: Status; label: string }> = {
  ok: { status: "done", label: "Done" }, needs_action: { status: "blocked", label: "Needs you" },
  waiting: { status: "blocked", label: "Waiting" }, down: { status: "error", label: "Down" },
  unavailable: { status: "error", label: "Unavailable" },
};

/** Steps that run at once; the others open a dialog with their form or guide. */
const DIRECT = new Set(["edge", "tunnel"]);

/** The setup rows of Flow: one read-back line and one action each. */
export function FlowSetup({ feed, now, notSetUp, busy, setBusy }: {
  feed: FlowFeed; now: number; notSetUp: boolean; busy: boolean; setBusy: (busy: boolean) => void;
}) {
  const [rows, setRows] = useState<SetupRow[] | null>(null);
  const [readFailed, setReadFailed] = useState(false);
  const [dialog, setDialog] = useState<SetupRow | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  const read = useCallback((signal: AbortSignal) => feed.readSetup(signal).then(
    ({ rows }) => { if (!signal.aborted) { setRows(rows); setReadFailed(false); } },
    () => { if (!signal.aborted) setReadFailed(true); },
  ), [feed]);
  useEffect(() => {
    const controller = new AbortController();
    void read(controller.signal);
    return () => controller.abort();
  }, [read]);

  async function run(body: { step: string } & Record<string, string | string[]>) {
    setBusy(true);
    setNotice(null);
    const controller = new AbortController();
    try {
      const next = await feed.setupStep(body, controller.signal);
      const report = next?.report;
      if (report && "notice" in report && report.notice) setNotice(report.notice);
      return null;
    } catch (error) {
      return error instanceof Error ? error.message : "Could not finish this step. Try again.";
    } finally {
      setBusy(false);
      void read(new AbortController().signal);
    }
  }

  const open = rows?.filter((row) => row.state !== "ok").length ?? 0;
  const list = rows && <ul className={rowList} aria-label="Setup steps">{rows.map((row) => <li key={row.id} className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 px-3 py-2.5">
    <StatusGlyph status={GLYPH[row.state].status} label={GLYPH[row.state].label} />
    <span className="font-medium">{ROW_NAMES[row.id] ?? row.id}</span>
    <span className={`min-w-0 basis-full text-muted-foreground sm:basis-auto sm:grow ${dataText}`}>
      {row.detail}{row.since_unix_secs !== null && ` · ${formatAge(now - row.since_unix_secs)}`}
    </span>
    {row.action && <ActionButton row={row} step={row.action.step} label={row.action.label} busy={busy}
      run={(step) => void run({ step }).then((failure) => { if (failure) setNotice(failure); })} open={setDialog} />}
  </li>)}</ul>;

  const body = <>
    {readFailed && <SectionNote>Could not read the setup steps.</SectionNote>}
    {!rows && !readFailed && <SectionNote>Reading the setup steps…</SectionNote>}
    {notice && <p role="status" className="border-t border-border px-3 py-2 text-muted-foreground">{notice}</p>}
    {list}
  </>;

  const allPass = rows !== null && open === 0 && !notSetUp;
  return <>
    {allPass ? <details className={panel}>
      <summary className={`cursor-pointer px-3 py-2 text-muted-foreground hover:text-foreground ${focusRing}`}>Setup · all checks pass</summary>
      {body}
    </details> : <section className={panel} aria-labelledby="flow-setup-title">
      <div className={sectionHead}>
        <h2 className="text-md font-semibold" id="flow-setup-title">Setup</h2>
        {rows && <Count value={open} />}
        <Button type="button" size="sm" variant="ghost" className="ml-auto" disabled={busy}
          onClick={() => void read(new AbortController().signal)}>Check again</Button>
      </div>
      {body}
    </section>}
    {dialog?.action && <SetupDialog step={dialog.action.step} label={dialog.action.label} detail={dialog.detail}
      busy={busy} submit={run} onClose={() => setDialog(null)} />}
  </>;
}

function ActionButton({ row, step, label, busy, run, open }: {
  row: SetupRow; step: string; label: string; busy: boolean; run: (step: string) => void; open: (row: SetupRow) => void;
}) {
  return <Button type="button" size="sm" variant="outline" disabled={busy} className="ml-auto"
    onClick={() => { if (DIRECT.has(step)) run(step); else open(row); }}>{label}</Button>;
}
