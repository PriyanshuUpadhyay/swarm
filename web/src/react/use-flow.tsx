import { useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import { ApiError } from "../core/api";
import type { FlowSnapshot } from "../core/flow";
import type { FlowFeed } from "../core/flow-feed";

export function useFlow(feed: FlowFeed) {
  const [snapshot, setSnapshot] = useState<FlowSnapshot | null>(feed.snapshot);
  const [readError, setReadError] = useState(feed.readError);
  const [busy, setBusy] = useState(false);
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

  async function togglePaused(pause: boolean) {
    const signal = lifetime.current?.signal;
    if (!signal || signal.aborted || busy) return;
    const active = () => !signal.aborted;

    setBusy(true);

    try {
      const next = pause ? await feed.pause(signal) : await feed.resume(signal);
      if (!active()) return;
      if (!next) {
        toast.error("Could not confirm Flow pause update. Please try again.");
      } else if (pause) {
        toast("Flow paused. New Slack mentions are skipped, and polling and Lead queue are held until resumed.");
      } else {
        toast("Flow resumed.");
      }
    } catch (error) {
      if (active()) {
        const msg = error instanceof ApiError ? error.message : "Could not update Flow pause state.";
        toast.error(msg);
      }
    } finally {
      if (active()) setBusy(false);
    }
  }

  return { snapshot, readError, busy, togglePaused };
}
