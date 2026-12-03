import { useEffect, useState } from "react";
import { Button } from "../components/ui/button";
import { ErrorLine, Frame } from "./lifecycle-shared";
import type { FlowControlFailure } from "./use-flow";
import type { FlowControl, ResolveOffer } from "../core/flow";
import type { FlowFeed } from "../core/flow-feed";

export type FlowDialog = Exclude<FlowControl, { kind: "resolve" }> | { kind: "resolve"; id: string };

type ResolveCheck = { kind: "checking" } | { kind: "failed" } | { kind: "ready"; offer: ResolveOffer };

export function FlowControlDialog({ dialog, feed, busy, onClose, onReturnFocus, commit }: {
  dialog: FlowDialog;
  feed: FlowFeed;
  busy: boolean;
  onClose: () => void;
  onReturnFocus: () => void;
  commit: (action: FlowControl) => Promise<FlowControlFailure | null>;
}) {
  const [check, setCheck] = useState<ResolveCheck>({ kind: "checking" });
  const [failure, setFailure] = useState<FlowControlFailure | null>(null);
  useEffect(() => {
    if (dialog.kind !== "resolve") return;
    const controller = new AbortController();
    void feed.resolveOffer(dialog.id, controller.signal).then(
      (offer) => { if (!controller.signal.aborted) setCheck({ kind: "ready", offer }); },
      () => { if (!controller.signal.aborted) setCheck({ kind: "failed" }); },
    );
    return () => controller.abort();
  }, [dialog, feed]);

  const stop = dialog.kind === "stop";
  const stopRun = dialog.kind === "stop-run";
  const turnOn = dialog.kind === "turn-on";
  const offer = check.kind === "ready" ? check.offer : null;
  const title = stop ? "Stop everything?" : stopRun ? "Stop this run?" : turnOn ? "Turn on flow?" : "Resolve wake";

  const description = stop
    ? "This stops working Flow runs and asks Paperclip to pause the Flow company. New events are ignored while Flow is stopped."
    : stopRun ? "This stops this run only. It does not turn off Flow."
    : turnOn ? "This resumes Paperclip if it may be paused. It does not replay events or restart runs."
    : "Flow checks Paperclip before it can free this item or link it to a run.";
  const action: FlowControl | null = dialog.kind === "resolve"
    ? offer && offer.choice !== "none" && failure?.status !== 409
      ? { kind: "resolve", id: dialog.id, choice: offer.choice }
      : null
    : dialog;
  const label = stop ? "Stop everything" : stopRun ? "Stop" : turnOn ? "Turn on flow"
    : offer?.choice === "no_run" ? "Free this item" : offer?.choice === "run_started" ? "Link this run" : "Resolve";

  async function submit() {
    if (!action || busy) return;
    setFailure(null);
    const result = await commit(action);
    if (result) setFailure(result);
    else onClose();
  }

  return <Frame open onClose={() => { if (!busy) onClose(); }} title={title} description={description}
    testid="flow-control-dialog" onCloseAutoFocus={(event) => { event.preventDefault(); onReturnFocus(); }}>
      {dialog.kind === "resolve" && <div role="status" className="h-20 overflow-y-auto text-sm [overflow-wrap:anywhere]">
        {check.kind === "checking" && <p>Checking Paperclip…</p>}
        {check.kind === "failed" && <p>Could not check Paperclip. This item stays parked.</p>}
        {offer?.choice === "none" && <p>{offer.reason}. This item stays parked.</p>}
        {failure?.status !== 409 && offer?.choice === "no_run" && <p>Paperclip shows no run for this item. If a run did start, freeing this item can start a second run.</p>}
        {failure?.status !== 409 && offer?.choice === "run_started" && <p>Paperclip found run <code>{offer.routine_run_id}</code> and issue <code>{offer.issue_id}</code>.</p>}
      </div>}
      <div className="flex justify-end gap-2">
        <Button type="button" variant="outline" disabled={busy} onClick={onClose}>Cancel</Button>
        <Button type="button" disabled={busy || !action} variant={stop || stopRun ? "outline" : "default"}
          className={stop || stopRun ? "text-failed hover:text-failed" : dialog.kind === "resolve" ? "w-32" : undefined}
          onClick={() => void submit()}>
          {busy ? "Working…" : label}
        </Button>
      </div>
      <ErrorLine text={failure?.message ?? null} />
  </Frame>;
}
