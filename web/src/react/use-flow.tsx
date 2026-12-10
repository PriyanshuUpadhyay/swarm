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
    setBusy(true);
    try {
      if (pause) {
        await feed.pause(signal);
        toast("Flow paused. New triggers will be skipped until resumed.");
      } else {
        await feed.resume(signal);
        toast("Flow resumed.");
      }
    } catch (error) {
      const msg = error instanceof ApiError ? error.message : "Could not update Flow pause state.";
      toast.error(msg);
    } finally {
      setBusy(false);
    }
  }

  return { snapshot, readError, busy, togglePaused };
}
