import { useCallback, useEffect, useRef, useState } from "react";
import { Button } from "../components/ui/button";
import { ApiError } from "../core/api";
import { allChecksPassText, type SetupPrefill, type SetupRow, type SetupSummary } from "../core/flow";
import type { FlowFeed } from "../core/flow-feed";
import { Count, dataText, panel, rowList, sectionHead, SectionNote } from "./flow-rows";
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
      Your Mac uses <strong>Composio</strong> to receive Slack mentions and poll Slack alert channels and Linear. You do not need a Slack app, public server, or Cloudflare tunnel. GitHub PR reviews use your local <code>gh</code> CLI.
    </p>
    <p className="mt-1">
      <strong>Deterministic Flow rules</strong> can filter draft and release PRs, group rapid pushes, and limit concurrent chats. They follow up in an existing chat or start a worktree chat (<strong>Chair → Coder → Checker → Reviewer</strong>).
    </p>
    <p className="mt-1">
      Flow sends drafts to your private Slack self-DM. When automatic thread replies are on, Flow posts root-cause findings in the alert thread where channel members can read them.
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

export type FlowSetupState = {
  rows: SetupRow[] | null;
  prefill: SetupPrefill | null;
  readFailed: boolean;
  dialogStep: string | null;
  setDialogStep: (step: string | null) => void;
  notice: { text: string; failed: boolean } | null;
  busy: boolean;
  disabled: boolean;
  refresh: () => void;
  submit: SubmitFn;
};

export function useFlowSetup(feed: FlowFeed, busy: boolean, setBusy: (busy: boolean) => void): FlowSetupState {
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

  const refresh = useCallback(() => {
    // read catches rejections internally and sets readFailed.
    void read(new AbortController().signal);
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
      refresh();
    }
  };

  return {
    rows,
    prefill,
    readFailed,
    dialogStep,
    setDialogStep,
    notice,
    busy,
    disabled: busy || refreshing,
    refresh,
    submit,
  };
}

export const FLOW_SETUP_PANEL_ID = "flow-setup-panel";

export function FlowSetupPanel({ setup, summary, visible, listenUrl, onHide }: {
  setup: FlowSetupState;
  summary: SetupSummary;
  visible: boolean;
  listenUrl: string;
  onHide?: () => void;
}) {
  return <>
    {visible && <section id={FLOW_SETUP_PANEL_ID} className={panel} aria-labelledby="flow-setup-title">
      <div className={sectionHead}>
        <h2 className="text-md font-semibold" id="flow-setup-title">Setup</h2>
        {summary.openCount > 0 && <Count value={summary.openCount} />}
        {summary.state === "ready" && <span className="text-xs text-muted-foreground">{allChecksPassText(summary.total)}</span>}
        <div className="ml-auto flex items-center gap-1.5">
          <Button type="button" size="sm" variant="ghost" disabled={setup.disabled}
            onClick={setup.refresh}>Check again</Button>
          {onHide && <Button type="button" size="sm" variant="ghost" onClick={onHide}>Hide</Button>}
        </div>
      </div>

      <SetupIntro />
      {setup.readFailed && <SectionNote>Could not read the setup steps.</SectionNote>}
      {!setup.rows && !setup.readFailed && <SectionNote>Checking local tools and Flow config…</SectionNote>}
      {setup.notice && <p role={setup.notice.failed ? "alert" : "status"}
        className={`border-t border-border px-3 py-2 text-xs [overflow-wrap:anywhere] ${setup.notice.failed ? "text-failed" : "text-muted-foreground"}`}>
        {setup.notice.text}
      </p>}
      {setup.rows && <SetupRows rows={setup.rows} disabled={setup.disabled} onOpen={setup.setDialogStep} />}
    </section>}

    {setup.dialogStep && setup.prefill && <SetupDialog step={setup.dialogStep} prefill={setup.prefill} listenUrl={listenUrl}
      busy={setup.busy} submit={setup.submit} onClose={() => setup.setDialogStep(null)}
      onCheck={() => {
        setup.setDialogStep(null);
        setup.refresh();
      }} />}
  </>;
}
