import { Button } from "../components/ui/button";
import type { App } from "../core/app";
import { isOpenNeed, type FlowNeed } from "../core/flow";
import { Count, Events, NeedRow, Notice, Notices, RunRow, SectionNote, dataText, focusRing, panel, rowList, sectionHead } from "./flow-rows";
import { useFlow } from "./use-flow";

export function Flow({ app }: { app: App }) {
  const { snapshot, readError, writeError, busy, rowsWaiting, lists, title, holdRows, setHandled, dismissWriteError } = useFlow(app.flow);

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
          {snapshot?.config && <p className={`text-muted-foreground ${dataText}`}>{snapshot.config.repo} · {snapshot.config.base_branch}</p>}
        </div>
      </header>
      <div className="mx-auto grid max-w-[1360px] gap-4 px-4 py-4 sm:px-6">
        {!snapshot && !readError && <p role="status" className="text-muted-foreground">Loading Flow…</p>}
        {writeError && <Notice alert>
          <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
            <span>{writeError}</span>
            <Button size="sm" variant="outline" onClick={dismissWriteError}>Dismiss</Button>
          </div>
        </Notice>}
        <div role="status" aria-atomic="false" className="grid gap-4">
          {readError && <Notice>{snapshot ? "Could not refresh Flow. Showing the last read." : "Could not load Flow."}</Notice>}
          {snapshot && <Notices snapshot={snapshot} />}
        </div>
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
                      run={runs.get(need.run_id)} now={snapshot.now_unix_secs} busy={busy} setHandled={setHandled} />)}</ul>}
                  {handled.length > 0 && <details className="border-t border-border">
                    <summary className={`cursor-pointer px-3 py-2 text-muted-foreground hover:text-foreground ${focusRing}`}>
                      <span className="mr-2">Handled</span><Count value={handled.length} />
                    </summary>
                    <ul className={rowList} aria-label="Handled entries">{handled.map((need) => <NeedRow key={need.id} need={need}
                      run={runs.get(need.run_id)} now={snapshot.now_unix_secs} busy={busy} setHandled={setHandled} />)}</ul>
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
    </main>
  );
}
