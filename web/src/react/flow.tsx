import { useRef, useState } from "react";
import { toast } from "sonner";
import { Button } from "../components/ui/button";
import type { App } from "../core/app";
import { flowNotices, isOpenNeed, type FlowNeed } from "../core/flow";
import { FlowControlDialog, type FlowDialog } from "./flow-control-dialog";
import { Count, Events, NeedRow, Notices, RunRow, SectionNote, dataText, focusRing, panel, rowList, sectionHead } from "./flow-rows";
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
    stopRun: async (run_id: string) => {
      const failure = await control({ kind: "stop-run", run_id });
      if (failure) toast.error(failure.message);
    },
  };
  const notices = snapshot && flowNotices(snapshot);
  const header = notices?.layout.header;

  const open = snapshot?.needs?.filter(isOpenNeed) ?? [];
  const handled = snapshot?.needs?.filter((need) => !isOpenNeed(need)) ?? [];
  const runs = new Map(snapshot?.runs?.map((run) => [run.run_id, run]));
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
                      run={runs.get(need.run_id)} now={snapshot.now_unix_secs} busy={busy} {...needActions} />)}</ul>}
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
                  <ul className={rowList}>{snapshot.runs.map((run) => <RunRow key={run.run_id} run={run} need={runNeeds.get(run.run_id)}
                    now={snapshot.now_unix_secs} events={snapshot.events?.filter((event) => !!run.issue_id && event.issue_id === run.issue_id) ?? []} />)}</ul>}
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
