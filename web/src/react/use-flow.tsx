import { useEffect, useRef, useState, type HTMLAttributes } from "react";
import { toast } from "sonner";
import { ApiError } from "../core/api";
import type { App } from "../core/app";
import { isOpenNeed, type FlowNeed, type FlowSnapshot } from "../core/flow";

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

export function useFlow(app: App, onCount: (count: number | null) => void) {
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


  return { snapshot, readError, writeError, busy, rowsWaiting, lists, title, holdRows, setHandled };
}

function writeFailure(error: unknown) {
  switch (error instanceof ApiError ? error.status : null) {
    case 404: return "This entry no longer exists. Wait for the list to refresh.";
    case 409: return "A newer run replaced this entry. It cannot be undone.";
    case 503: return "The entries are busy. Try again in a moment.";
    default: return "Could not save the change. Try again in a moment.";
  }
}
