import { useEffect, useRef, useState, type HTMLAttributes } from "react";
import { toast } from "sonner";
import { ApiError } from "../core/api";
import type { App } from "../core/app";
import { isOpenNeed, type FlowNeed, type FlowSnapshot } from "../core/flow";
import { Count, Events, NeedRow, Notice, Notices, RunRow, SectionNote, dataText, focusRing, panel, rowList, sectionHead } from "./flow-rows";

const POLL_MS = 5_000;
const MAX_BACKOFF_MS = 60_000;
const READ_TIMEOUT_MS = 5_000;
// The server can wait ten seconds for the needs-you lock.
const WRITE_TIMEOUT_MS = 15_000;
const ROW_HOLD_MS = 5_000;

function sameOrder<T>(a: T[] | null, b: T[] | null, same: (x: T, y: T) => boolean) {
  return a === null || b === null ? a === b : a.length === b.length && a.every((item, i) => same(item, b[i]));
}

function changesRows(before: FlowSnapshot, after: FlowSnapshot) {
  return !sameOrder(before.runs, after.runs, (a, b) => a.run_id === b.run_id)
    || !sameOrder(before.needs, after.needs, (a, b) => a.id === b.id && isOpenNeed(a) === isOpenNeed(b))
    || !sameOrder(before.events, after.events, (a, b) => a.source === b.source && a.delivery_id === b.delivery_id && a.at_unix_secs === b.at_unix_secs);
}

export function Flow({ app, onCount }: { app: App; onCount: (count: number | null) => void }) {
  const [snapshot, setSnapshot] = useState<FlowSnapshot | null>(null);
  const [readError, setReadError] = useState(false);
  const [writeError, setWriteError] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [rowsWaiting, setRowsWaiting] = useState(false);
  const lifetime = useRef<AbortController | null>(null);
  const writeSeq = useRef(0);
  const writing = useRef(false);
  const shown = useRef<FlowSnapshot | null>(null);
  const waiting = useRef<FlowSnapshot | null>(null);
  const lists = useRef<HTMLDivElement>(null);
  const title = useRef<HTMLHeadingElement>(null);
  const holdTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const pointer = useRef(false);
  const lastToast = useRef<string | number | undefined>(undefined);

  function clearWaiting() {
    clearTimeout(holdTimer.current);
    holdTimer.current = undefined;
    waiting.current = null;
    setRowsWaiting(false);
  }

  function publish(next: FlowSnapshot) {
    clearWaiting();
    shown.current = next;
    setSnapshot(next);
    onCount(next.needs?.filter(isOpenNeed).length ?? null);
  }

  function flush() {
    if (waiting.current) publish(waiting.current);
  }

  useEffect(() => {
    const controller = new AbortController();
    lifetime.current = controller;
    let timer: ReturnType<typeof setTimeout>;
    let failures = 0;

    async function read() {
      const seq = writeSeq.current;
      try {
        if (writing.current) return;
        const signal = AbortSignal.any([controller.signal, AbortSignal.timeout(READ_TIMEOUT_MS)]);
        const next = await app.api.flow(signal);
        if (controller.signal.aborted || seq !== writeSeq.current) return;
        failures = 0;
        setReadError(false);
        setWriteError(null);

        // Keep the target of a click or key press in place. A user action publishes its own result.
        if (shown.current && changesRows(shown.current, next) && (pointer.current || lists.current?.contains(document.activeElement))) {
          waiting.current = next;
          setRowsWaiting(true);
          holdTimer.current ??= setTimeout(flush, ROW_HOLD_MS);
        } else publish(next);
      } catch {
        if (!controller.signal.aborted && seq === writeSeq.current) {
          failures = Math.min(5, failures + 1);
          setReadError(true);
        }
      } finally {
        const delay = failures ? Math.min(MAX_BACKOFF_MS, POLL_MS * 2 ** (failures - 1) * (1 + Math.random() / 4)) : POLL_MS;
        if (!controller.signal.aborted) timer = setTimeout(() => void read(), delay);
      }
    }
    void read();
    return () => {
      controller.abort();
      clearTimeout(timer);
      clearTimeout(holdTimer.current);
      holdTimer.current = undefined;
      if (lastToast.current !== undefined) toast.dismiss(lastToast.current);
    };
  }, [app, onCount]);

  const holdRows: HTMLAttributes<HTMLElement> = {
    onPointerEnter: (event) => { pointer.current = event.pointerType !== "touch"; },
    onPointerLeave: () => { pointer.current = false; flush(); },
    onBlur: (event) => { if (!pointer.current && !lists.current?.contains(event.relatedTarget)) flush(); },
  };

  async function setHandled(need: FlowNeed, handled: boolean) {
    const signal = lifetime.current?.signal;
    if (!signal || signal.aborted || writing.current) return;

    writing.current = true;
    writeSeq.current++;
    clearWaiting();
    setBusy(need.id);
    setWriteError(null);

    try {
      const deadline = AbortSignal.any([signal, AbortSignal.timeout(WRITE_TIMEOUT_MS)]);
      const next = await app.api.setFlowHandled({ id: need.id, handled }, deadline);
      if (signal.aborted) return;
      const moveFocus = document.activeElement?.closest("[data-flow-need-action]");
      if (moveFocus) title.current?.focus({ preventScroll: true });
      publish(next);
      setReadError(false);

      if (lastToast.current !== undefined) toast.dismiss(lastToast.current);
      if (handled) {
        lastToast.current = toast(`${need.issue_key ?? need.run_id} marked as handled.`, {
          action: <button type="button" data-button ref={(button) => {
            if (moveFocus && document.activeElement === title.current) button?.focus({ preventScroll: true });
          }} onClick={() => void setHandled(need, false)}>Undo</button>,
        });
      }
    } catch (error) {
      if (!signal.aborted) setWriteError(writeFailure(error));
    } finally {
      writing.current = false;
      if (!signal.aborted) setBusy(null);
    }
  }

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
        {readError && <Notice>{snapshot ? "Could not refresh Flow. Showing the last read." : "Could not load Flow."}</Notice>}
        {writeError && <Notice alert>{writeError}</Notice>}
        {snapshot && <>
          <Notices snapshot={snapshot} />
          {rowsWaiting && <p role="status" className="text-xs text-muted-foreground">New rows will show shortly.</p>}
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

function writeFailure(error: unknown) {
  switch (error instanceof ApiError ? error.status : null) {
    case 404: return "This entry no longer exists. Wait for the list to refresh.";
    case 409: return "A newer run replaced this entry. It cannot be undone.";
    case 503: return "The entries are busy. Try again in a moment.";
    default: return "Could not save the change. Try again in a moment.";
  }
}
