import { useRef, useState } from "react";
import { Button } from "../components/ui/button";
import type { App } from "../core/app";
import { flowBlockers, flowNotices, isOpenNeed, type FlowNeed, type FlowTree } from "../core/flow";
import { FlowControlDialog, type FlowDialog } from "./flow-control-dialog";
import { Count, Events, NeedRow, Notices, RunRow, SectionNote, dataText, focusRing, panel, rowList, sectionHead } from "./flow-rows";
import { TaskTree, leadText } from "./flow-tree";
import { useFlow } from "./use-flow";

export function Flow({ app }: { app: App }) {
  const { snapshot, readError, busy, rowsWaiting, lists, title, holdRows, setHandled, control } = useFlow(app.flow);
  const [dialog, setDialog] = useState<FlowDialog | null>(null);
  const trigger = useRef<HTMLButtonElement | null>(null);
  function openDialog(next: FlowDialog, element: HTMLButtonElement) {
    trigger.current = element;
    setDialog(next);
  }
  const needActions = {
    setHandled,
    resolve: (id: string, element: HTMLButtonElement) => openDialog({ kind: "resolve", id }, element),
    stopRun: (run_id: string, element: HTMLButtonElement) => openDialog({ kind: "stop-run", run_id }, element),
  };
  const notices = snapshot && flowNotices(snapshot);
  const header = notices?.layout.header;

  const open = snapshot?.needs?.filter(isOpenNeed) ?? [];
  const handled = snapshot?.needs?.filter((need) => !isOpenNeed(need)) ?? [];
  const runs = new Map(snapshot?.runs?.map((run) => [run.run_id, run]));
  const blockers = snapshot && flowBlockers(snapshot);
  const runTrees = new Map<string, FlowTree>();
  for (const tree of snapshot?.trees ?? []) {
    const run = tree.lead_run_id ?? snapshot?.runs?.find((run) => run.parent_issue_id === tree.parent_issue_id)?.run_id;
    if (run) runTrees.set(run, tree);
  }
  const runNeeds = new Map<string, FlowNeed>();
  for (const need of snapshot?.needs ?? []) {
    if (!runNeeds.has(need.run_id) || isOpenNeed(need)) runNeeds.set(need.run_id, need);
  }

  return (
    <main className="min-h-0 min-w-0 flex-1 overflow-auto">
      <header className="border-b border-border px-4 py-3 sm:px-6">
        <div className="mx-auto flex max-w-[1360px] flex-wrap items-center justify-between gap-x-4 gap-y-1">
          <h1 ref={title} tabIndex={-1} className="text-md font-semibold">Flow</h1>
          <div className="flex flex-wrap items-center gap-3">
            {header && <p className={`text-muted-foreground ${dataText}`}>{header.repo} · {header.base}</p>}
            {snapshot && <Button type="button" size="sm" variant="outline" className="text-failed hover:text-failed"
              disabled={busy !== null} onClick={(event) => openDialog({ kind: "stop" }, event.currentTarget)}>Stop everything…</Button>}
          </div>
        </div>
      </header>

      <div className="mx-auto grid max-w-[1360px] gap-4 px-4 py-4 sm:px-6">
        {!snapshot && !readError && <p role="status" className="text-muted-foreground">Loading Flow…</p>}
        <Notices notices={notices} readError={readError} busy={busy !== null}
          turnOn={(element) => openDialog({ kind: "turn-on" }, element)} />

        {snapshot && <>
          <p role="status" className="min-h-4 text-xs text-muted-foreground">{rowsWaiting ? "Updates will show shortly." : ""}</p>
          <div ref={lists} className="grid min-w-0 gap-4">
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
                    const tree = runTrees.get(run.run_id);
                    const events = snapshot.events?.filter((event) => event.issue_id === (tree?.parent_issue_id ?? run.issue_id) && event.issue_id !== null) ?? [];
                    const stale = tree && (snapshot.paperclip.state !== "ok" || snapshot.unavailable.includes(`tree:${tree.parent_issue_id}`));
                    return <RunRow key={run.run_id} run={run} need={runNeeds.get(run.run_id)} now={snapshot.now_unix_secs} events={events}
                      lead={tree ? leadText(tree.lead_result) : undefined}
                      tree={tree && blockers ? <TaskTree tree={tree} blockers={blockers} event={events[0]} stale={!!stale} /> : undefined} />;
                  })}</ul>}
              </section>
            </div>

            <details {...holdRows} className={panel}>
              <summary className={`cursor-pointer px-3 py-2 text-muted-foreground hover:text-foreground ${focusRing}`}>
                <span className="mr-2">Last 20 events</span>{snapshot.events && <Count value={snapshot.events.length} />}
              </summary>
              {snapshot.events === null ? <SectionNote>Events are unavailable.</SectionNote> : snapshot.events.length === 0 ?
                <SectionNote>No events yet.</SectionNote> : <Events events={snapshot.events} now={snapshot.now_unix_secs} />}
            </details>
          </div>
        </>}
      </div>
      {dialog && <FlowControlDialog dialog={dialog} feed={app.flow} busy={busy !== null}
        onClose={() => setDialog(null)} commit={control}
        onReturnFocus={() => {
          const target = trigger.current?.isConnected ? trigger.current : title.current;
          target?.focus({ preventScroll: true });
        }} />}
    </main>
  );
}
