import { useRef, useState } from "react";
import { toast } from "sonner";
import { Button } from "../components/ui/button";
import type { App } from "../core/app";
import { flowBlockers, flowNotices, isOpenNeed, type FlowNeed, type NeedAction } from "../core/flow";
import { FlowControlDialog, type FlowDialog } from "./flow-control-dialog";
import { FlowPaperclipFrame } from "./flow-paperclip";
import { Count, Events, NeedRow, Notices, RunRow, SectionNote, dataText, focusRing, panel, rowList, sectionHead } from "./flow-rows";
import { FlowSetup } from "./flow-setup";
import { TaskTree } from "./flow-tree";
import { useFlow } from "./use-flow";

export function Flow({ app }: { app: App }) {
  const { snapshot, readError, busy, rowsWaiting, lists, title, holdRows, setHandled, control } = useFlow(app.flow);
  const [dialog, setDialog] = useState<FlowDialog | null>(null);
  const [setupBusy, setSetupBusy] = useState(false);
  const [view, setView] = useState<"overview" | "paperclip">("overview");
  const [paperclipUrl, setPaperclipUrl] = useState<string | null>(null);
  const trigger = useRef<HTMLButtonElement | null>(null);

  function openPaperclip(href: string) {
    setPaperclipUrl(href);
    setView("paperclip");
  }

  function openDialog(next: FlowDialog, element: HTMLButtonElement) {
    trigger.current = element;
    setDialog(next);
  }

  function act(action: NeedAction, need: FlowNeed, element: HTMLButtonElement) {
    const run = runs.get(need.run_id);
    switch (action) {
      case "resolve": return openDialog({ kind: "resolve", id: need.id }, element);
      case "stop-run": return openDialog({ kind: "stop-run", run_id: need.run_id }, element);
      // Approve has no dialog, so its failure shows as a toast.
      case "ask-approve":
        return void control({ kind: "ask", id: need.id, approve: true }).then((failure) => {
          if (failure) toast.error(<span role="alert" className="[overflow-wrap:anywhere]">{failure.message}</span>);
        });
      case "ask-decline": return openDialog({ kind: "ask", id: need.id, cause: need.cause }, element);
      case "approve-push":
      case "refuse-push":
        return openDialog({ kind: "push", run_id: need.run_id, approve: action === "approve-push", fork: need.kind === "needs_fork" }, element);
      case "start-again":
        return openDialog({ kind: "start-again", run_id: need.run_id, key: need.issue_key ?? need.run_id, child: !!run?.parent_issue_id }, element);
      case "handled": return void setHandled(need, isOpenNeed(need));
    }
  }

  const needActions = { setHandled, act, openPaperclip };
  const notices = snapshot && flowNotices(snapshot);
  // One key in one parent, so the panel keeps its open dialog when the config appears. With a
  // config it sits below Needs you and Runs, so its rows arriving do not move their buttons.
  const setupPanel = snapshot && <FlowSetup key="setup" feed={app.flow} now={snapshot.now_unix_secs}
    notSetUp={!snapshot.config} busy={setupBusy || busy !== null} setBusy={setSetupBusy} />;
  const header = notices?.layout.header;

  const open = snapshot?.needs?.filter(isOpenNeed) ?? [];
  const handled = snapshot?.needs?.filter((need) => !isOpenNeed(need)) ?? [];
  const runs = new Map(snapshot?.runs?.map((run) => [run.run_id, run]));
  const blockers = snapshot && flowBlockers(snapshot);
  const oldestEvents = new Map((snapshot?.events ?? []).flatMap((event) => event.issue_id ? [[event.issue_id, event] as const] : []));
  const runNeeds = new Map<string, FlowNeed>();
  for (const need of snapshot?.needs ?? []) {
    if (!runNeeds.has(need.run_id) || isOpenNeed(need)) runNeeds.set(need.run_id, need);
  }

  return (
    <main className={view === "paperclip" ? "flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden" : "min-h-0 min-w-0 flex-1 overflow-auto"}>
      <header className="shrink-0 border-b border-border px-4 py-3 sm:px-6">
        <div className="mx-auto flex max-w-[1360px] flex-wrap items-center justify-between gap-x-4 gap-y-1">
          <div className="flex flex-wrap items-center gap-3">
            <h1 ref={title} tabIndex={-1} className="text-md font-semibold">Flow</h1>
            <div className="seg" role="tablist" aria-label="Flow view">
              <button type="button" role="tab" aria-pressed={view === "overview"} aria-selected={view === "overview"}
                className={`h-7 cursor-pointer ${focusRing}`} onClick={() => setView("overview")}>Overview</button>
              <button type="button" role="tab" aria-pressed={view === "paperclip"} aria-selected={view === "paperclip"}
                className={`h-7 cursor-pointer ${focusRing}`} onClick={() => setView("paperclip")}>Paperclip</button>
            </div>
          </div>
          <div className="flex flex-wrap items-center gap-3">
            {header && <p className={`text-muted-foreground ${dataText}`}>{header.repo} · {header.base}</p>}
            {snapshot && <Button type="button" size="sm" variant="outline" className="text-failed hover:text-failed"
              disabled={busy !== null} onClick={(event) => openDialog({ kind: "stop" }, event.currentTarget)}>Stop everything…</Button>}
          </div>
        </div>
      </header>

      {view === "paperclip" ? <FlowPaperclipFrame
        baseUrl={snapshot?.config?.paperclip_web_url ?? null}
        targetUrl={paperclipUrl}
        state={snapshot?.paperclip.state ?? "no_data"}
        onResetTarget={() => setPaperclipUrl(null)}
        onOpenSetup={() => setView("overview")}
      /> : <div className="mx-auto grid max-w-[1360px] gap-4 px-4 py-4 sm:px-6">
        {!snapshot && !readError && <p role="status" className="text-muted-foreground">Loading Flow…</p>}
        <Notices notices={notices} readError={readError} busy={busy !== null}
          turnOn={(element) => openDialog({ kind: "turn-on" }, element)} />

        {snapshot && <>
          <p role="status" className="min-h-4 text-xs text-muted-foreground">{rowsWaiting ? "Updates will show shortly." : ""}</p>
          <div ref={lists} className="grid min-w-0 gap-4">
            {!snapshot.config && setupPanel}
            <div className="grid min-w-0 items-start gap-4 xl:grid-cols-[minmax(0,5fr)_minmax(0,6fr)]">
              <section {...holdRows} className={panel} aria-labelledby="flow-needs-title">
                <div className={sectionHead}>
                  <h2 className="text-md font-semibold" id="flow-needs-title">Needs you</h2>
                  {snapshot.needs !== null && <Count value={open.length} />}
                </div>

                {snapshot.needs === null ? <SectionNote>Needs-you entries are unavailable.</SectionNote> : <>
                  {open.length === 0 ? <SectionNote>No open entries.</SectionNote> :
                    <ul className={rowList} aria-label="Open entries">{open.map((need) => <NeedRow key={need.id} need={need}
                      run={runs.get(need.run_id)} now={snapshot.now_unix_secs} busy={busy}
                      waits={blockers?.waits.get(need.issue_id)?.size} {...needActions} />)}</ul>}
                  {handled.length > 0 && <details className="border-t border-border">
                    <summary className={`cursor-pointer px-3 py-2 text-muted-foreground hover:text-foreground ${focusRing}`}>
                      <span className="mr-2">Handled</span><Count value={handled.length} />
                    </summary>
                    <ul className={rowList} aria-label="Handled entries">{handled.map((need) => <NeedRow key={need.id} need={need}
                      run={runs.get(need.run_id)} now={snapshot.now_unix_secs} busy={busy} {...needActions} />)}</ul>
                  </details>}
                </>}
              </section>

              <section {...holdRows} className={panel} aria-labelledby="flow-runs-title">
                <div className={sectionHead}>
                  <h2 className="text-md font-semibold" id="flow-runs-title">Runs</h2>
                  {snapshot.runs !== null && <Count value={snapshot.runs.length} />}
                  <p className="text-xs text-muted-foreground">Runs today and open from earlier</p>
                </div>
                {snapshot.runs === null ? <SectionNote>Runs are unavailable.</SectionNote> :
                  snapshot.runs.length === 0 ? <SectionNote>No runs to show.</SectionNote> :
                  <ul className={rowList}>{snapshot.runs.map((run) => {
                    const events = snapshot.events?.filter((event) => event.issue_id === run.issue_id && event.issue_id !== null) ?? [];
                    return <RunRow key={run.run_id} run={run} need={runNeeds.get(run.run_id)} now={snapshot.now_unix_secs} events={events} openPaperclip={openPaperclip} />;
                  })}</ul>}
              </section>
            </div>

            {snapshot.config && setupPanel}
            {blockers && snapshot.trees.length > 0 && <section {...holdRows} className={panel} aria-labelledby="flow-trees-title">
              <div className={sectionHead}>
                <h2 className="text-md font-semibold" id="flow-trees-title">Task trees</h2>
                <Count value={snapshot.trees.length} />
              </div>
              <ul className={rowList}>{snapshot.trees.map((tree) => <TaskTree key={tree.parent_issue_id}
                tree={tree} blockers={blockers} event={oldestEvents.get(tree.parent_issue_id)} openPaperclip={openPaperclip} />)}</ul>
            </section>}

            <details {...holdRows} className={panel}>
              <summary className={`cursor-pointer px-3 py-2 text-muted-foreground hover:text-foreground ${focusRing}`}>
                <span className="mr-2">Last 20 events</span>{snapshot.events && <Count value={snapshot.events.length} />}
              </summary>
              {snapshot.events === null ? <SectionNote>Events are unavailable.</SectionNote> : snapshot.events.length === 0 ?
                <SectionNote>No events yet.</SectionNote> : <Events events={snapshot.events} now={snapshot.now_unix_secs} />}
            </details>
          </div>
        </>}
      </div>}
      {dialog && <FlowControlDialog dialog={dialog} feed={app.flow} busy={busy !== null}
        onClose={() => setDialog(null)} commit={control}
        onReturnFocus={() => {
          const target = trigger.current?.isConnected ? trigger.current : title.current;
          target?.focus({ preventScroll: true });
        }} />}
    </main>
  );
}
