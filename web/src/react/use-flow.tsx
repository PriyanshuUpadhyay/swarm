import { useEffect, useRef, useState, type HTMLAttributes } from "react";
import { toast } from "sonner";
import { ApiError } from "../core/api";
import type { FlowFeed } from "../core/flow-feed";
import { changesLayout, FLOW_ERROR, type FlowControl, type FlowNeed, type ReadView } from "../core/flow";
import { shownErrors } from "./errors";

const ROW_HOLD_MS = 5_000;
const CONTROL_UNCONFIRMED = "Could not confirm the action. Check Flow before you try again.";
/** Conflicts that say the page shows an old state of the entry, so it reads Flow again. */
const STALE: readonly string[] = [FLOW_ERROR.pushRunning, FLOW_ERROR.askNotPending, FLOW_ERROR.notBlockedYet, FLOW_ERROR.runLive];
export type FlowControlFailure = { message: string; status?: number };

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
            // On window blur, keep Undo focused instead of letting Sonner restore the old focus.
            if (!event.relatedTarget && !document.hasFocus()) event.stopPropagation();
            else toast.dismiss(id);
          }} onClick={() => void setHandled(need, false)}>Undo</button>,
        });

        lastToast.current = id;
      }

    } catch (error) {
      if (!signal.aborted) {
        const message = writeFailure(error, need.issue_key ?? need.run_id);
        shownErrors.report(message);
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

  async function control(action: FlowControl): Promise<FlowControlFailure | null> {
    const signal = lifetime.current?.signal;
    if (!signal || signal.aborted || writing.current) return { message: "Flow is busy. Try again." };

    writing.current = true;
    clearWaiting();
    setBusy(action.kind === "stop-run" ? action.run_id : action.kind);

    try {
      const next = await feed.control(action, signal);
      if (!next || signal.aborted) return { message: CONTROL_UNCONFIRMED };

      publish({ snapshot: next, readError: false });

      if (action.kind === "stop" && next.report && "pause" in next.report) {
        const { pause, not_proved } = next.report;
        const paperclip = pause === "paused" ? "Paperclip paused."
          : pause === "not_sent" ? "No Paperclip pause was sent."
          : "Paperclip pause was not confirmed.";
        const groups = not_proved.length ? ` Groups not confirmed: ${not_proved.join(", ")}.` : "";
        toast(`Flow stopped. ${paperclip}${groups}`);
      } else if (action.kind === "start-again" && next.report && "new_issue_key" in next.report) {
        toast(`Started again as ${next.report.new_issue_key}.${next.report.notice ? ` ${next.report.notice}.` : ""}`);
      } else if (action.kind === "turn-on" && next.report && "notice" in next.report) {
        toast(next.report.notice);
      }
      return null;

    } catch (error) {
      const status = error instanceof ApiError ? error.status : undefined;
      const message = controlFailure(action.kind, error);
      if (!signal.aborted) {
        shownErrors.report(message);
        const stale = error instanceof ApiError && error.code !== undefined && STALE.includes(error.code);
        if (action.kind === "stop" || (action.kind === "stop-run" && status === 409) || stale) {
          feed.refresh();
        }
      }
      return { message, status };
    } finally {
      writing.current = false;
      if (!signal.aborted) setBusy(null);
    }
  }

  return { ...view, busy, rowsWaiting, lists, title, holdRows, setHandled, control };
}

function controlFailure(kind: FlowControl["kind"], error: unknown) {
  const status = error instanceof ApiError ? error.status : undefined;
  // These routes answer in plain words: a missing entry, a running push, Paperclip's refusal, a
  // push that could not start on this Mac.
  const answers = kind === "push" || kind === "ask" || kind === "start-again";
  if (answers && error instanceof ApiError && (error.status < 500 || error.status === 502 || (kind === "push" && error.status === 500))) {
    return error.message;
  }
  if (status === 503) return "Flow is busy. Try again.";

  if (kind === "stop" && error instanceof ApiError && error.code === FLOW_ERROR.invalidConfiguration) {
    return "Invalid Flow configuration. Flow stays stopped.";
  }
  if (kind === "turn-on" && status === 502) return "Paperclip did not confirm the resume. Flow stays stopped.";
  if (kind === "resolve" && error instanceof ApiError && status === 409) return error.message;
  if (kind === "stop-run" && error instanceof ApiError && status === 409) {
    if (error.code === FLOW_ERROR.noOpenSourceClosure) return "This run no longer has an open source closure.";
    if (error.code === FLOW_ERROR.stopNotProved) return "Could not confirm this run stopped. The entry stays open.";
  }
  return CONTROL_UNCONFIRMED;
}

function writeFailure(error: unknown, entry: string) {
  switch (error instanceof ApiError ? error.status : null) {
    case 404: return `${entry} no longer exists.`;
    case 409:
      if (error instanceof ApiError) {
        if (error.code === FLOW_ERROR.stopClaimed) return `Stop was already requested for ${entry}.`;
        if (error.code === FLOW_ERROR.superseded) return `A newer run replaced ${entry}. This change cannot be made.`;
        if (error.code === FLOW_ERROR.wakeUnknown) return "Only Resolve can close an unknown wake.";
      }
      return `Could not save the change for ${entry}. Check Flow and try again.`;
    case 503: return `Could not save the change for ${entry}. Entries are busy. Try again in a moment.`;
    default: return `Could not save the change for ${entry}. Try again in a moment.`;
  }
}
