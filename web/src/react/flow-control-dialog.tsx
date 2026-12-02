import { useEffect, useState } from "react";
import { Button } from "../components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "../components/ui/dialog";
import type { FlowControl, ResolveOffer } from "../core/flow";
import type { FlowFeed } from "../core/flow-feed";

export type FlowDialog = { kind: "stop" | "turn-on" } | { kind: "resolve"; id: string };

type ResolveCheck = { kind: "checking" } | { kind: "failed" } | { kind: "ready"; offer: ResolveOffer };

export function FlowControlDialog({ dialog, feed, busy, onClose, onReturnFocus, commit }: {
  dialog: FlowDialog;
  feed: FlowFeed;
  busy: boolean;
  onClose: () => void;
  onReturnFocus: () => void;
  commit: (action: FlowControl) => Promise<string | null>;
}) {
  const [check, setCheck] = useState<ResolveCheck>({ kind: "checking" });
  const [error, setError] = useState<string | null>(null);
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
  const turnOn = dialog.kind === "turn-on";
  const offer = check.kind === "ready" ? check.offer : null;
  const title = stop ? "Stop everything?" : turnOn ? "Turn on flow?" : "Resolve wake";
  const description = stop
    ? "This stops working Flow runs and asks Paperclip to pause the Flow company. New events are ignored while Flow is stopped."
    : turnOn
      ? "This resumes Paperclip if it may be paused. It does not replay events or restart runs."
      : "Flow checks Paperclip before it can free this item or link it to a run.";
  const action: FlowControl | null = dialog.kind === "resolve"
    ? offer && offer.choice !== "none" ? { kind: "resolve", id: dialog.id, choice: offer.choice } : null
    : { kind: dialog.kind };
  const label = stop ? "Stop everything" : turnOn ? "Turn on flow" : offer?.choice === "no_run" ? "Free this item" : "Link this run";

  async function submit() {
    if (!action || busy) return;
    setError(null);
    const failure = await commit(action);
    if (failure) {
      setError(failure);
      if (action.kind === "resolve") setCheck({ kind: "ready", offer: { choice: "none", reason: "Could not confirm the choice" } });
    } else onClose();
  }

  return <Dialog open onOpenChange={(open) => { if (!open && !busy) onClose(); }}>
    <DialogContent className="grid w-[min(440px,calc(100vw-32px))] gap-3 p-4"
      onCloseAutoFocus={(event) => { event.preventDefault(); onReturnFocus(); }}>
      <DialogTitle>{title}</DialogTitle>
      <DialogDescription>{description}</DialogDescription>
      {dialog.kind === "resolve" && <div role="status" className="text-sm [overflow-wrap:anywhere]">
        {check.kind === "checking" && <p>Checking Paperclip…</p>}
        {check.kind === "failed" && <p>Could not check Paperclip. This item stays parked.</p>}
        {offer?.choice === "none" && !error && <p>{offer.reason}. This item stays parked.</p>}
        {offer?.choice === "no_run" && <p>Paperclip shows no run for this item. If a run did start, freeing this item can start a second run.</p>}
        {offer?.choice === "run_started" && <p>Paperclip found run <code>{offer.routine_run_id}</code> and issue <code>{offer.issue_id}</code>.</p>}
      </div>}
      {error && <p role="alert" className="text-failed">{error}</p>}
      <div className="flex flex-wrap justify-end gap-2">
        <Button type="button" variant="outline" disabled={busy} onClick={onClose}>Cancel</Button>
        {action && <Button type="button" disabled={busy} variant={stop ? "outline" : "default"}
          className={stop ? "text-failed hover:text-failed" : undefined} onClick={() => void submit()}>
          {busy ? "Working…" : label}
        </Button>}
      </div>
    </DialogContent>
  </Dialog>;
}
