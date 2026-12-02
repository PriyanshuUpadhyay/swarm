import { useEffect, useRef, useState, type HTMLAttributes } from "react";
import { toast } from "sonner";
import { ApiError } from "../core/api";
import type { FlowFeed } from "../core/flow-feed";
import { changesRows, flowNoticeLayout, type FlowNeed, type FlowSnapshot } from "../core/flow";

const ROW_HOLD_MS = 5_000;

type ReadView = { snapshot: FlowSnapshot | null; readError: boolean };

function changesLayout(before: ReadView, after: ReadView) {
  if (before.readError !== after.readError) return true;
  if (!before.snapshot || !after.snapshot) return before.snapshot !== after.snapshot;
  return changesRows(before.snapshot, after.snapshot) || flowNoticeLayout(before.snapshot) !== flowNoticeLayout(after.snapshot);
}

export function useFlow(feed: FlowFeed) {
  const [view, setView] = useState<ReadView>({ snapshot: feed.snapshot, readError: feed.readError });
  const [busy, setBusy] = useState<string | null>(null);
  const [rowsWaiting, setRowsWaiting] = useState(false);
  const lifetime = useRef<AbortController | null>(null);
  const writing = useRef(false);
  const shown = useRef(view);
  const waiting = useRef<ReadView | null>(null);
  const lists = useRef<HTMLDivElement>(null);
  const title = useRef<HTMLHeadingElement>(null);
  const holdTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const pointer = useRef(false);
  const lastToast = useRef<string | number | undefined>(undefined);
  const lastWriteError = useRef<string | number | undefined>(undefined);

  function clearWaiting() {
    clearTimeout(holdTimer.current);
    holdTimer.current = undefined;
    waiting.current = null;
    setRowsWaiting(false);
  }

  function publish(next: ReadView) {
    clearWaiting();
    shown.current = next;
    setView(next);
  }

  function flush() {
    if (waiting.current) publish(waiting.current);
  }

  useEffect(() => {
    const controller = new AbortController();
    lifetime.current = controller;

    const unsubscribe = feed.subscribe((update) => {
      if (update === "write") return; // The write action moves focus before it publishes rows.
      const next = { snapshot: feed.snapshot, readError: feed.readError };

      // A banner above the lists can move a target even when the rows do not change.
      if (changesLayout(shown.current, next) && (pointer.current || lists.current?.contains(document.activeElement))) {
        waiting.current = next;
        setRowsWaiting(true);
        holdTimer.current ??= setTimeout(flush, ROW_HOLD_MS);
      } else publish(next);
    });
    if (feed.snapshot !== shown.current.snapshot || feed.readError !== shown.current.readError) {
      publish({ snapshot: feed.snapshot, readError: feed.readError });
    }

    return () => {
      unsubscribe();
      controller.abort();
      clearTimeout(holdTimer.current);
      holdTimer.current = undefined;
      if (lastToast.current !== undefined) toast.dismiss(lastToast.current);
      if (lastWriteError.current !== undefined) toast.dismiss(lastWriteError.current);
    };
  }, [feed]);

  const holdRows: HTMLAttributes<HTMLElement> = {
    onPointerEnter: (event) => { pointer.current = event.pointerType !== "touch"; },
    onPointerLeave: () => {
      pointer.current = false;
      if (!lists.current?.contains(document.activeElement)) flush();
    },
    onBlur: (event) => { if (!pointer.current && !lists.current?.contains(event.relatedTarget)) flush(); },
  };

  async function setHandled(need: FlowNeed, handled: boolean) {
    const signal = lifetime.current?.signal;
    if (!signal || signal.aborted || writing.current) return;

    writing.current = true;
    clearWaiting();
    setBusy(need.id);
    if (lastWriteError.current !== undefined) toast.dismiss(lastWriteError.current);

    try {
      const next = await feed.setHandled({ id: need.id, handled }, signal);
      if (!next || signal.aborted) return;
      const moveFocus = document.activeElement?.closest("[data-flow-need-action]");
      if (moveFocus) title.current?.focus({ preventScroll: true });
      publish({ snapshot: next, readError: false });

      if (lastToast.current !== undefined) toast.dismiss(lastToast.current);
      if (handled) {
        const id = toast(`${need.issue_key ?? need.run_id} marked as handled.`, {
          duration: moveFocus ? Infinity : undefined,
          action: <button type="button" data-button ref={(button) => {
            if (!button || !moveFocus) return;
            if (document.activeElement === title.current) button.focus({ preventScroll: true });
            else toast.dismiss(id);
          }} onBlur={(event) => {
            if (!moveFocus) return;
            // Sonner restores focus to the old element if it sees a blur with no destination.
            if (!event.relatedTarget) event.stopPropagation();
            else if (event.relatedTarget instanceof Element) toast.dismiss(id);
          }} onClick={() => void setHandled(need, false)}>Undo</button>,
        });
        lastToast.current = id;
      }
    } catch (error) {
      if (!signal.aborted) {
        const message = writeFailure(error, need.issue_key ?? need.run_id);
        lastWriteError.current = toast.error(<span role="alert" className="[overflow-wrap:anywhere]">{message}</span>, {
          duration: Infinity,
          cancel: { label: "Dismiss", onClick: () => title.current?.focus({ preventScroll: true }) },
        });
      }
    } finally {
      writing.current = false;
      if (!signal.aborted) setBusy(null);
    }
  }

  return { ...view, busy, rowsWaiting, lists, title, holdRows, setHandled };
}

function writeFailure(error: unknown, entry: string) {
  switch (error instanceof ApiError ? error.status : null) {
    case 404: return `${entry} no longer exists.`;
    case 409: return `A newer run replaced ${entry}. This change cannot be made.`;
    case 503: return `Could not save the change for ${entry}. Entries are busy. Try again in a moment.`;
    default: return `Could not save the change for ${entry}. Try again in a moment.`;
  }
}
