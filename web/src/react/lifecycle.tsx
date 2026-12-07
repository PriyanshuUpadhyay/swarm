// The lifecycle dialogs (S3): Create and Import Project, the
// project setup script, one confirm dialog, and Archived chats.
// Each reads only its own field of `app.life.state`.

import { LoaderCircleIcon } from "lucide-react";
import { useEffect, useState, useSyncExternalStore } from "react";
import type { App } from "../core/app";
import type { Confirm } from "../core/lifecycle-state";
import { Button } from "../components/ui/button";
import { Frame, ErrorLine } from "./lifecycle-shared";
import { ProjectDialog, SetupScriptDialog } from "./lifecycle-project";
import { ClosedDialog, ImportDialog } from "./lifecycle-chats";

export function LifecycleDialogs({ app }: { app: App }) {
  const dialog = useSyncExternalStore(app.life.subscribe, () => app.life.state.dialog);
  switch (dialog?.kind) {
    case "project": return <ProjectDialog app={app} project={dialog} />;
    case "setupScript": return <SetupScriptDialog app={app} target={dialog} />;
    case "confirm": return <ConfirmDialog app={app} confirm={dialog} />;
    case "closed": return <ClosedDialog app={app} />;
    case "imports": return <ImportDialog app={app} />;
    case "rename": case "settingsConfirm": case undefined: return null;
  }
}

function ConfirmDialog({ app, confirm }: { app: App; confirm: Confirm }) {
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => setError(null), [confirm]);
  return (
    <Frame open onClose={() => !busy && app.life.close("confirm")} title={confirm.title} testid="confirm">
          <p className="text-sm break-words whitespace-pre-wrap select-text" data-testid="confirm-body">
            {confirm.body}
          </p>
          <ErrorLine text={error} />
          <div className="flex justify-end gap-2">
            <Button type="button" variant="ghost" size="sm" disabled={busy} onClick={() => app.life.close("confirm")}>
              Cancel
            </Button>
            <Button
              type="button"
              size="sm"
              data-testid="confirm-action"
              data-autofocus={confirm.cancelFirst ? undefined : ""}
              variant="destructive"
              disabled={busy || confirm.blocked}
              onClick={async () => {
                setBusy(true);
                setError(await app.life.confirmed());
                setBusy(false);
              }}
            >
              {busy && <LoaderCircleIcon className="animate-spin motion-reduce:animate-none" />}
              {confirm.action}
            </Button>
          </div>
    </Frame>
  );
}
