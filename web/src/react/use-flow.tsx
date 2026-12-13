import { useCallback, useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import { ApiError } from "../core/api";
import type { FlowSnapshot } from "../core/flow";
import type { FlowFeed } from "../core/flow-feed";

export function useFlow(feed: FlowFeed) {
  const [snapshot, setSnapshot] = useState<FlowSnapshot | null>(feed.snapshot);
  const [readError, setReadError] = useState(feed.readError);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const lifetime = useRef<AbortController | null>(null);

  useEffect(() => {
    const controller = new AbortController();
    lifetime.current = controller;

    const sync = () => {
      setSnapshot(feed.snapshot);
      setReadError(feed.readError);
    };

    const unsubscribe = feed.subscribe(sync);
    sync();

    return () => {
      unsubscribe();
      controller.abort();
    };
  }, [feed]);

  const runWrite = useCallback(async (
    op: (signal: AbortSignal) => Promise<FlowSnapshot | undefined>,
    fallbackError: string,
    onDone: (next: FlowSnapshot | undefined) => void,
  ) => {
    const signal = lifetime.current?.signal;
    if (!signal || signal.aborted || busyRef.current) return;
    const active = () => !signal.aborted;

    busyRef.current = true;
    setBusy(true);

    try {
      const next = await op(signal);
      if (active()) onDone(next);
    } catch (error) {
      if (active()) {
        const msg = error instanceof ApiError ? error.message : fallbackError;
        toast.error(msg);
      }
    } finally {
      busyRef.current = false;
      if (active()) setBusy(false);
    }
  }, []);

  const togglePaused = useCallback((pause: boolean) => runWrite(
    (signal) => (pause ? feed.pause(signal) : feed.resume(signal)),
    "Could not update Flow pause state.",
    (next) => {
      if (!next) {
        toast.error("Could not confirm Flow pause update. Please try again.");
      } else if (pause) {
        toast("Flow paused. New Slack mentions are skipped, and polling and Lead queue are held until resumed.");
      } else {
        toast("Flow resumed.");
      }
    },
  ), [feed, runWrite]);

  const resendEvent = useCallback((eventKey: string) => runWrite(
    (signal) => feed.resendEvent(eventKey, signal),
    "Could not resend Flow event.",
    (next) => {
      if (!next) {
        toast.error("Could not confirm event resend. Please try again.");
      } else if (next.paused) {
        toast("Event queued for Flow Lead. It will send when Flow resumes.");
      } else {
        toast("Event queued to resend to Flow Lead.");
      }
    },
  ), [feed, runWrite]);

  const dismissEvent = useCallback((eventKey: string) => runWrite(
    (signal) => feed.dismissEvent(eventKey, signal),
    "Could not dismiss Flow event.",
    (next) => {
      if (!next) {
        toast.error("Could not confirm event dismissal. Please try again.");
      } else {
        toast("Event dismissed from pending queue.", {
          action: {
            label: "Undo",
            onClick: () => void resendEvent(eventKey),
          },
        });
      }
    },
  ), [feed, resendEvent, runWrite]);

  return { snapshot, readError, busy, togglePaused, resendEvent, dismissEvent };
}
