import { useEffect, useState } from "react";
import { Button } from "../components/ui/button";
import { ErrorLine, Frame } from "./lifecycle-shared";
import type { FlowControlFailure } from "./use-flow";
import type { FlowControl, ResolveOffer } from "../core/flow";
import type { FlowFeed } from "../core/flow-feed";

export type FlowDialog = Exclude<FlowControl, { kind: "resolve" | "push" | "ask" | "start-again" }>
  | { kind: "resolve"; id: string }
  | { kind: "push"; run_id: string; approve: boolean; fork: boolean }
  | { kind: "ask"; id: string; cause: string }
  | { kind: "start-again"; run_id: string; key: string; child: boolean };

/** The title, text, button and the action of a confirm dialog with no lookup. */
function confirmText(dialog: Exclude<FlowDialog, { kind: "resolve" }>): { title: string; description: string; label: string; action: FlowControl; failed: boolean } {
  switch (dialog.kind) {
    case "stop": return { title: "Stop everything?", label: "Stop everything", failed: true, action: dialog,
      description: "This stops working Flow runs and asks Paperclip to pause the Flow company. New events are ignored while Flow is stopped." };
    case "stop-run": return { title: "Stop this run?", label: "Stop", failed: true, action: dialog,
      description: "This stops this run only. It does not turn off Flow." };
    case "turn-on": return { title: "Turn on flow?", label: "Turn on flow", failed: false, action: dialog,
      description: "This resumes Paperclip if it may be paused. It does not replay events or restart runs." };
    case "push": {
      const action: FlowControl = { kind: "push", run_id: dialog.run_id, approve: dialog.approve };
      return dialog.approve
        ? { title: "Approve this push?", label: "Approve push", failed: false, action,
          description: `This pushes the branch flow/${dialog.run_id} to ${dialog.fork ? "your fork" : "origin"}. It never pushes to another branch and never forces. A push can take up to 10 minutes.` }
        : { title: "Refuse this push?", label: "Refuse push", failed: true, action,
          description: `This deletes refs/flow/${dialog.run_id} in the trusted clone. Nothing is pushed, and the work of this run is gone.` };
    }
    case "ask": return { title: "Decline this request?", label: "Decline", failed: true,
      action: { kind: "ask", id: dialog.id, approve: false },
      description: `Paperclip tells the agent that you declined: ${dialog.cause}.` };
    case "start-again": return { title: "Start this task again?", label: "Start again", failed: false,
      action: { kind: "start-again", run_id: dialog.run_id },
      description: `This cancels ${dialog.key} in Paperclip and makes a new task with the same title, text, parent and agent. The new task starts one new run.${dialog.child ? " The cancelled task keeps its place in the tree limit." : ""}` };
  }
}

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

  const offer = check.kind === "ready" ? check.offer : null;
  const confirm = dialog.kind === "resolve" ? null : confirmText(dialog);
  const title = confirm?.title ?? "Resolve wake";
  const description = confirm?.description ?? "Flow checks Paperclip before it can free this item or link it to a run.";
  const action: FlowControl | null = dialog.kind === "resolve"
    ? offer && offer.choice !== "none" && failure?.status !== 409
      ? { kind: "resolve", id: dialog.id, choice: offer.choice }
      : null
    : confirm?.action ?? null;
  const label = confirm?.label
    ?? (offer?.choice === "no_run" ? "Free this item" : offer?.choice === "run_started" ? "Link this run" : "Resolve");
  const failed = confirm?.failed ?? false;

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
        <Button type="button" disabled={busy || !action} variant={failed ? "outline" : "default"}
          className={failed ? "text-failed hover:text-failed" : dialog.kind === "resolve" ? "w-32" : undefined}
          onClick={() => void submit()}>
          {busy ? "Working…" : label}
        </Button>
      </div>
      <ErrorLine text={failure?.message ?? null} />
  </Frame>;
}
