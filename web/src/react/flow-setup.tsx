import { useCallback, useEffect, useRef, useState } from "react";
import { Button } from "../components/ui/button";
import { ApiError } from "../core/api";
import type { SetupPrefill, SetupRow } from "../core/flow";
import type { FlowFeed } from "../core/flow-feed";
import { Count, dataText, focusRing, panel, rowList, sectionHead, SectionNote } from "./flow-rows";
import { SetupDialog } from "./flow-setup-dialog";
import type { SubmitFn } from "./flow-setup-shared";
import { StatusGlyph, type Status } from "./status";

const GLYPH: Record<SetupRow["state"], { status: Status; label: string }> = {
  ok: { status: "done", label: "Ready" },
  needs_action: { status: "blocked", label: "Needs setup" },
  waiting: { status: "blocked", label: "Waiting" },
};

const UNCONFIRMED = "Could not confirm this step. Check the setup rows before trying again.";

function SetupIntro() {
  return <div className="border-t border-border bg-selected/40 px-3 py-2.5 text-xs text-muted-foreground">
    <p className="font-medium text-foreground">How Swarm Flow works (and why it uses Composio)</p>
    <p className="mt-1">
      Flow uses <strong>Composio</strong> so your Mac can receive Slack channel mentions in real time and poll Linear without creating a Slack app, running a public server, or setting up Cloudflare tunnels. GitHub PR reviews run directly through your local <code>gh</code> CLI. Every trigger goes to one persistent <strong>Flow Lead</strong> chat in Swarm that inspects your active and recent chats, avoids duplicate work, follows up on existing chats when things change, or spawns fresh worktree chats (<strong>Chair → Coder → Checker → Reviewer</strong>) and sends drafts only to your private Slack self-DM.
    </p>
  </div>;
}

function SetupRows({ rows, disabled, onOpen }: { rows: SetupRow[]; disabled: boolean; onOpen: (step: string) => void }) {
  return <ul className={rowList} aria-label="Setup steps">{rows.map((row) => (
    <li key={row.id} className="flex min-w-0 flex-wrap items-center gap-x-2.5 gap-y-1 px-3 py-2.5">
      <StatusGlyph status={GLYPH[row.state].status} label={GLYPH[row.state].label} />
      <span className="font-medium">{row.title}</span>
      <span className={`min-w-0 basis-full text-muted-foreground sm:basis-auto sm:grow ${dataText}`}>{row.detail}</span>
      <Button type="button" size="sm" variant="outline" disabled={disabled} className="ml-auto"
        onClick={() => onOpen(row.action.step)}>{row.action.label}</Button>
    </li>
  ))}</ul>;
}

function SetupBody({ rows, readFailed, notice, disabled, onOpen }: {
  rows: SetupRow[] | null; readFailed: boolean; notice: { text: string; failed: boolean } | null;
  disabled: boolean; onOpen: (step: string) => void;
}) {
  return <>
    <SetupIntro />
    {readFailed && <SectionNote>Could not read the setup steps.</SectionNote>}
    {!rows && !readFailed && <SectionNote>Checking local tools and Flow config…</SectionNote>}
    {notice && <p role={notice.failed ? "alert" : "status"}
      className={`border-t border-border px-3 py-2 text-xs [overflow-wrap:anywhere] ${notice.failed ? "text-failed" : "text-muted-foreground"}`}>
      {notice.text}
    </p>}
    {rows && <SetupRows rows={rows} disabled={disabled} onOpen={onOpen} />}
  </>;
}

export function FlowSetup({ feed, notSetUp, listenUrl, busy, setBusy }: {
  feed: FlowFeed;
  notSetUp: boolean;
  listenUrl: string;
  busy: boolean;
  setBusy: (busy: boolean) => void;
}) {
  const [rows, setRows] = useState<SetupRow[] | null>(null);
  const [prefill, setPrefill] = useState<SetupPrefill | null>(null);
  const [readFailed, setReadFailed] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [dialogStep, setDialogStep] = useState<string | null>(null);
  const [notice, setNotice] = useState<{ text: string; failed: boolean } | null>(null);
  const lastRead = useRef(0);

  const read = useCallback((signal: AbortSignal) => {
    const seq = ++lastRead.current;
    const current = () => !signal.aborted && seq === lastRead.current;
    setRefreshing(true);

    return feed.readSetup(signal).then(
      (data) => {
        if (!current()) return;
        setRows(data.rows);
        setPrefill(data.prefill);
        setReadFailed(false);
        setRefreshing(false);
      },
      () => {
        if (!current()) return;
        setReadFailed(true);
        setRefreshing(false);
      },
    );
  }, [feed]);

  useEffect(() => {
    const controller = new AbortController();
    // read catches rejections internally and updates readFailed.
    void read(controller.signal);
    return () => controller.abort();
  }, [read]);

  const submit: SubmitFn = async (body) => {
    setBusy(true);
    setNotice(null);
    const controller = new AbortController();

    try {
      const result = await feed.setupStep(body, controller.signal);
      if (result.report?.notice) setNotice({ text: result.report.notice, failed: false });
      return { error: null, result };
    } catch (error) {
      return { error: error instanceof ApiError ? error.message : UNCONFIRMED };
    } finally {
      setBusy(false);
      // read catches rejections internally and disables row opens until prefill refreshes.
      void read(new AbortController().signal);
    }
  };

  const disabled = busy || refreshing;
  const openCount = rows?.filter((row) => row.state !== "ok").length ?? 0;
  const allPass = rows !== null && openCount === 0 && !notSetUp;
  const body = <SetupBody rows={rows} readFailed={readFailed} notice={notice} disabled={disabled} onOpen={setDialogStep} />;

  return <>
    {allPass ? <details className={panel}>
      <summary className={`cursor-pointer px-3 py-2 text-muted-foreground hover:text-foreground ${focusRing}`}>
        Setup · all {rows.length} checks pass
      </summary>
      {body}
    </details> : <section className={panel} aria-labelledby="flow-setup-title">
      <div className={sectionHead}>
        <h2 className="text-md font-semibold" id="flow-setup-title">Setup</h2>
        {rows && <Count value={openCount} />}
        <Button type="button" size="sm" variant="ghost" className="ml-auto" disabled={disabled}
          onClick={() => {
            // read catches rejections internally and sets readFailed.
            void read(new AbortController().signal);
          }}>Check again</Button>
      </div>
      {body}
    </section>}
    {dialogStep && prefill && <SetupDialog step={dialogStep} prefill={prefill} listenUrl={listenUrl}
      busy={busy} submit={submit} onClose={() => setDialogStep(null)}
      onCheck={() => {
        setDialogStep(null);
        // read catches rejections internally and updates rows/prefill.
        void read(new AbortController().signal);
      }} />}
  </>;
}
