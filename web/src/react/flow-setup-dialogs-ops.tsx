import { useState } from "react";
import { Button } from "../components/ui/button";
import { CopyLine, DialogShell, Field, SaveFooter, SwitchRow, type StepProps } from "./flow-setup-shared";

export function MonitorDialog({ prefill, busy, submit, onClose }: StepProps) {
  const [enabled, setEnabled] = useState(prefill.monitor_enabled);
  const [channelIds, setChannelIds] = useState(prefill.monitor_channel_ids);
  const [includePatterns, setIncludePatterns] = useState(prefill.monitor_include_patterns);
  const [excludePatterns, setExcludePatterns] = useState(prefill.monitor_exclude_patterns);
  const [replyInThread, setReplyInThread] = useState(prefill.monitor_reply_in_thread);
  const [failure, setFailure] = useState<string | null>(null);

  async function save() {
    setFailure(null);
    const { error } = await submit({
      step: "monitor",
      enabled,
      channel_ids: channelIds.split(",").map((s) => s.trim()).filter(Boolean),
      include_patterns: includePatterns.split(",").map((s) => s.trim()).filter(Boolean),
      exclude_patterns: excludePatterns.split(",").map((s) => s.trim()).filter(Boolean),
      reply_in_thread: replyInThread,
    });
    if (error) setFailure(error); else onClose();
  }

  return <DialogShell title="7. Slack monitoring channels (optional)"
    description={`Polls configured Slack alert channels every ${prefill.monitor_poll_interval_secs} s via Composio (including bot alerts and Slack blocks), triggers root-cause analysis runs, posts findings back in the alert thread, and opens a Draft PR when a scoped code fix passes checks and review.`}
    busy={busy} onClose={onClose} failure={failure} footer={<SaveFooter busy={busy} onClose={onClose} onSave={save} />}>
    <div className="grid gap-2.5">
      <SwitchRow checked={enabled} onChange={setEnabled} disabled={busy} testid="flow-monitor-enabled"
        label="Enable Slack monitoring channel RCA intake" />
      {enabled && <>
        <Field label="Slack channel IDs (comma separated, C... or G...)" value={channelIds}
          placeholder="C0BQULE3LAY" disabled={busy} onChange={setChannelIds} />
        <div className="grid gap-2 sm:grid-cols-2">
          <Field label="Include keywords (comma separated; blank matches all)" value={includePatterns}
            placeholder="new spike" disabled={busy} onChange={setIncludePatterns} />
          <Field label="Exclude keywords (optional, comma separated)" value={excludePatterns}
            placeholder="recovered, still firing" disabled={busy} onChange={setExcludePatterns} />
        </div>
        <SwitchRow checked={replyInThread} onChange={setReplyInThread} disabled={busy} testid="flow-monitor-reply-thread"
          label="Auto-post RCA findings in the alert's Slack thread (Needs input stays in self-DM)" />
      </>}
    </div>
  </DialogShell>;
}

export function PromptsDialog({ prefill, busy, submit, onClose }: StepProps) {
  const [failure, setFailure] = useState<string | null>(null);
  const [confirmReset, setConfirmReset] = useState(false);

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
      <p className="text-xs text-muted-foreground">Prompt folder (lead.md, slack-mention.md, slack-monitor.md, linear-task.md, pr-review.md):</p>
      <CopyLine text={prefill.prompts_dir} what="prompts folder path" />
      {confirmReset && <p role="alert" className="text-xs text-failed">
        Overwriting replaces your local edits in lead.md, slack-mention.md, slack-monitor.md, linear-task.md, and pr-review.md with Swarm defaults.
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
      Triggered chats run as your normal macOS user in fresh git worktrees using your local tools. The prompt templates instruct every chat to open draft PRs and draft replies only and wait for your approval before merging or posting publicly.
    </p>
  </DialogShell>;
}
