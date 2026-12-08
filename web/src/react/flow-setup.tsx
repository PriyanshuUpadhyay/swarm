import { useCallback, useEffect, useRef, useState } from "react";
import { Button } from "../components/ui/button";
import { formatAge } from "../core/age";
import { ApiError } from "../core/api";
import type { SetupRow, SetupStep } from "../core/flow";
import type { FlowFeed } from "../core/flow-feed";
import { Count, dataText, focusRing, panel, rowList, sectionHead, SectionNote } from "./flow-rows";
import { SetupDialog } from "./flow-setup-dialog";
import { StatusGlyph, type Status } from "./status";

const ROW_NAMES: Record<string, string> = {
  paperclip: "Paperclip", company: "Company and project", routine: "Agent and routine", proxy: "flow-proxy",
  limits: "Limits", jobs: "Background jobs", keys: "Paperclip keys", agent_user: "Agent user", box: "Agent box",
  accounts: "Accounts", slack: "Slack", linear: "Linear", edge: "Cloudflare edge",
};

const GLYPH: Record<SetupRow["state"], { status: Status; label: string }> = {
  ok: { status: "done", label: "Done" }, needs_action: { status: "blocked", label: "Needs you" },
  waiting: { status: "blocked", label: "Waiting" }, down: { status: "error", label: "Down" },
  unavailable: { status: "error", label: "Unavailable" },
};

/** Steps that run at once; the others open a dialog with their form or guide. */
const DIRECT = new Set(["edge", "tunnel", "box"]);
/** A step that timed out or lost its connection may still have run on the server. */
const UNCONFIRMED = "Could not confirm this step. Check the setup rows before you try again.";

/** The setup rows of Flow: one read-back line and one action each. */
export function FlowSetup({ feed, now, notSetUp, busy, setBusy }: {
  feed: FlowFeed; now: number; notSetUp: boolean; busy: boolean; setBusy: (busy: boolean) => void;
}) {
  const [rows, setRows] = useState<SetupRow[] | null>(null);
  const [readFailed, setReadFailed] = useState(false);
  const [dialog, setDialog] = useState<SetupRow | null>(null);
  const [notice, setNotice] = useState<{ text: string; failed: boolean } | null>(null);
  const lastRead = useRef(0);

  // Only the newest read shows, so a slow older read cannot replace newer rows.
  const read = useCallback((signal: AbortSignal) => {
    const seq = ++lastRead.current;
    const current = () => !signal.aborted && seq === lastRead.current;
    return feed.readSetup(signal).then(
      ({ rows }) => { if (current()) { setRows(rows); setReadFailed(false); } },
      () => { if (current()) setReadFailed(true); },
    );
  }, [feed]);
  useEffect(() => {
    const controller = new AbortController();
    void read(controller.signal);
    return () => controller.abort();
  }, [read]);

  async function run(body: SetupStep) {
    setBusy(true);
    setNotice(null);
    const controller = new AbortController();
    try {
      const next = await feed.setupStep(body, controller.signal);
      const report = next.report;
      if (report && "notice" in report && report.notice) setNotice({ text: report.notice, failed: false });
      return null;
    } catch (error) {
      // The server's refusals are plain words; a browser timeout or network error is not.
      return error instanceof ApiError ? error.message : UNCONFIRMED;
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
    {/* run() catches every error and returns it, and the notice shows it. */}
    {row.action && <ActionButton row={row} step={row.action.step} label={row.action.label} busy={busy}
      run={(step) => void run({ step }).then((failure) => { if (failure) setNotice({ text: failure, failed: true }); })} open={setDialog} />}
  </li>)}</ul>;

  const body = <>
    {readFailed && <SectionNote>Could not read the setup steps.</SectionNote>}
    {!rows && !readFailed && <SectionNote>Reading the setup steps…</SectionNote>}
    {notice && <Notice {...notice} />}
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
      busy={busy} submit={run} onClose={() => setDialog(null)}
      onCheck={() => { setDialog(null); void read(new AbortController().signal); }} />}
  </>;
}

/** A step's notice; a failed step reads as an alert. */
function Notice({ text, failed }: { text: string; failed: boolean }) {
  return <p role={failed ? "alert" : "status"}
    className={`border-t border-border px-3 py-2 [overflow-wrap:anywhere] ${failed ? "text-failed" : "text-muted-foreground"}`}>{text}</p>;
}

function ActionButton({ row, step, label, busy, run, open }: {
  row: SetupRow; step: string; label: string; busy: boolean; run: (step: string) => void; open: (row: SetupRow) => void;
}) {
  return <Button type="button" size="sm" variant="outline" disabled={busy} className="ml-auto"
    onClick={() => { if (DIRECT.has(step)) run(step); else open(row); }}>{label}</Button>;
}
