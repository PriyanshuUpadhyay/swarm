import { useState } from "react";
import { Button } from "../components/ui/button";
import { CopyLine, DialogShell, type StepProps } from "./flow-setup-shared";

export function PromptsDialog({ prefill, busy, submit, onClose }: StepProps) {
  const [failure, setFailure] = useState<string | null>(null);
  const [confirmReset, setConfirmReset] = useState(false);
  const fileList = prefill.prompt_files.join(", ");

  async function write(overwrite: boolean) {
    setFailure(null);
    const { error } = await submit({ step: "prompts", overwrite });
    if (error) setFailure(error); else onClose();
  }

  return <DialogShell title="8. Multi-agent prompts"
    description="Your persistent Flow Lead (lead.md) triages every trigger and delegates to worker chats following editable Markdown prompts: Chair plans, spawns Coder (code.complex) and Checker (checker) panes, runs independent Reviewer seats (review.check + review.deep) up to 3 rounds, and opens a Draft PR only after checks and review pass."
    busy={busy} onClose={onClose} failure={failure} footer={confirmReset ? <>
      <Button type="button" variant="outline" disabled={busy} onClick={() => setConfirmReset(false)}>Keep my edits</Button>
      <Button type="button" variant="outline" disabled={busy} className="text-failed hover:text-failed"
        onClick={() => {
          // write handles errors into local failure state.
          void write(true);
        }}>Overwrite all prompts</Button>
    </> : <>
      <Button type="button" variant="outline" disabled={busy} onClick={onClose}>Close</Button>
      <Button type="button" variant="outline" disabled={busy} onClick={() => setConfirmReset(true)}>Reset all defaults</Button>
      <Button type="button" disabled={busy} onClick={() => {
        // write handles errors into local failure state.
        void write(false);
      }}>{busy ? "Writing…" : "Write missing defaults"}</Button>
    </>}>
    <div className="grid gap-2">
      <p className="text-xs text-muted-foreground">Prompt folder ({fileList}):</p>
      <CopyLine text={prefill.prompts_dir} what="prompts folder path" />
      {confirmReset && <p role="alert" className="text-xs text-failed">
        Overwriting replaces your local edits in {fileList} with Swarm defaults.
      </p>}
    </div>
  </DialogShell>;
}

export function BridgeDialog({ listenUrl, busy, submit, onClose }: StepProps) {
  const [failure, setFailure] = useState<string | null>(null);

  async function run(step: "bridge_install" | "bridge_uninstall") {
    setFailure(null);
    const { error } = await submit({ step });
    if (error) setFailure(error); else onClose();
  }

  return <DialogShell title="9. Install & start local Flow bridge"
    description={`Writes Swarm's bundled bridge.py, run-listener.sh, config.json, and missing prompt files, stores a random HMAC signing secret in macOS Keychain, and loads both local LaunchAgents (flow-composio-bridge on ${listenUrl} and flow-composio-listener).`}
    busy={busy} onClose={onClose} failure={failure} footer={<>
      <Button type="button" variant="outline" disabled={busy} onClick={onClose}>Cancel</Button>
      <Button type="button" variant="outline" disabled={busy} className="text-failed hover:text-failed"
        onClick={() => {
          // run handles errors into local failure state.
          void run("bridge_uninstall");
        }}>Stop & remove jobs</Button>
      <Button type="button" disabled={busy} onClick={() => {
        // run handles errors into local failure state.
        void run("bridge_install");
      }}>{busy ? "Installing…" : "Install & start"}</Button>
    </>}>
    <p className="text-xs text-muted-foreground">
      Triggered chats run as your normal macOS user in fresh git worktrees using your local tools. Chats open Draft PRs only and wait for approval before merging. When monitoring-channel thread replies are enabled, completed RCA summaries post automatically to the alert thread while Needs input and errors stay in your private self-DM.
    </p>
  </DialogShell>;
}
