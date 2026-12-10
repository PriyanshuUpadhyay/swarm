import { useState, type ReactNode } from "react";
import { Button } from "../components/ui/button";
import { Input } from "../components/ui/input";
import type { FlowStepResult, SetupPrefill, SetupStep } from "../core/flow";
import { copyText } from "./copy";
import { dataText } from "./flow-rows";
import { ErrorLine, Frame, Label } from "./lifecycle-shared";

export type SubmitFn = (body: SetupStep) => Promise<{ error: string | null; result?: FlowStepResult }>;
export type StepProps = {
  prefill: SetupPrefill;
  listenUrl: string;
  busy: boolean;
  submit: SubmitFn;
  onClose: () => void;
  onCheck: () => void;
};

export const INPUT_CLASS = "[@media(pointer:coarse)]:text-[16px]";

export function CopyLine({ text, what }: { text: string; what: string }) {
  return <div className="flex min-w-0 items-start gap-2">
    <code className={`min-w-0 grow rounded-sm bg-selected px-2 py-1 ${dataText}`}>{text}</code>
    <Button type="button" size="sm" variant="outline" onClick={() => void copyText(text, what)}>Copy</Button>
  </div>;
}

export function StepBox({ n, title, children }: { n: number; title: string; children: ReactNode }) {
  return <div className="grid gap-1.5 rounded-md border border-border px-3 py-2">
    <p className="text-xs font-medium text-foreground">{n}. {title}</p>
    {children}
  </div>;
}

export function FlowToggle({ checked, onChange, label, disabled }: {
  checked: boolean; onChange: (next: boolean) => void; label: string; disabled: boolean;
}) {
  return <label className="flex cursor-pointer items-center gap-2 text-sm text-foreground">
    <input type="checkbox" checked={checked} disabled={disabled} onChange={(e) => onChange(e.target.checked)} />
    <span>{label}</span>
  </label>;
}

export function DialogShell({ title, description, busy, onClose, failure, info, footer, children }: {
  title: string; description: string; busy: boolean; onClose: () => void;
  failure?: string | null; info?: string | null; footer: ReactNode; children: ReactNode;
}) {
  return <Frame open onClose={() => { if (!busy) onClose(); }} title={title} description={description}
    testid="flow-setup-dialog" wide>
    {children}
    {info && <p role="status" className="text-xs text-muted-foreground [overflow-wrap:anywhere]">{info}</p>}
    <div className="flex flex-wrap justify-end gap-2">{footer}</div>
    <ErrorLine text={failure ?? null} />
  </Frame>;
}

export function GithubDialog({ prefill, busy, submit, onClose }: StepProps) {
  const [enabled, setEnabled] = useState(prefill.github_enabled);
  const [username, setUsername] = useState(prefill.github_username);
  const [reviewReq, setReviewReq] = useState(prefill.github_trigger_on_review_requested);
  const [assigned, setAssigned] = useState(prefill.github_trigger_on_assigned);
  const [failure, setFailure] = useState<string | null>(null);

  async function save() {
    setFailure(null);
    const { error } = await submit({
      step: "github",
      enabled,
      username: username.trim(),
      trigger_on_review_requested: reviewReq,
      trigger_on_assigned: assigned,
    });
    if (error) setFailure(error); else onClose();
  }

  return <DialogShell title="5. GitHub PR code review intake"
    description={`Uses your local GitHub CLI (gh) to poll PRs where your review is requested or you are assigned every ${prefill.github_poll_interval_secs} s. Each PR opens a Swarm chat running /swarm:code-review walk and stops before posting anything to GitHub.`}
    busy={busy} onClose={onClose} failure={failure} footer={<>
      <Button type="button" variant="outline" disabled={busy} onClick={onClose}>Cancel</Button>
      <Button type="button" disabled={busy} onClick={() => void save()}>{busy ? "Saving…" : "Save"}</Button>
    </>}>
    <div className="grid gap-2.5">
      <StepBox n={1} title="Ensure GitHub CLI is installed and signed in">
        <CopyLine text="brew install gh && gh auth login" what="GitHub CLI login command" />
      </StepBox>
      <FlowToggle checked={enabled} onChange={setEnabled} disabled={busy} label="Enable GitHub PR review intake" />
      {enabled && <>
        <Label text="GitHub username (leave blank to auto-detect from gh)">
          <Input value={username} placeholder="your-github-handle" disabled={busy} className={INPUT_CLASS}
            autoComplete="off" spellCheck={false} onChange={(e) => setUsername(e.target.value)} />
        </Label>
        <FlowToggle checked={reviewReq} onChange={setReviewReq} disabled={busy} label="Trigger when review is requested (review-requested:@me)" />
        <FlowToggle checked={assigned} onChange={setAssigned} disabled={busy} label="Trigger when assigned to PR (assignee:@me)" />
      </>}
    </div>
  </DialogShell>;
}

export function LinearDialog({ prefill, busy, submit, onClose }: StepProps) {
  const [enabled, setEnabled] = useState(prefill.linear_enabled);
  const [teamId, setTeamId] = useState(prefill.linear_team_id);
  const [labelId, setLabelId] = useState(prefill.linear_label_id);
  const [labelName, setLabelName] = useState(prefill.linear_label_name || "ready-for-agent");
  const [failure, setFailure] = useState<string | null>(null);

  async function save() {
    setFailure(null);
    const { error } = await submit({
      step: "linear",
      enabled,
      team_id: teamId.trim(),
      label_id: labelId.trim(),
      label_name: labelName.trim() || "ready-for-agent",
    });
    if (error) setFailure(error); else onClose();
  }

  return <DialogShell title="6. Linear ticket intake (optional)"
    description={`Polls your Linear team every ${prefill.linear_poll_interval_secs} s via Composio for issues carrying a trigger label. Read-only on Linear, and requires no Linear admin role or public webhook.`}
    busy={busy} onClose={onClose} failure={failure} footer={<>
      <Button type="button" variant="outline" disabled={busy} onClick={onClose}>Cancel</Button>
      <Button type="button" disabled={busy} onClick={() => void save()}>{busy ? "Saving…" : "Save"}</Button>
    </>}>
    <div className="grid gap-2.5">
      <StepBox n={1} title="Connect Linear in Composio">
        <CopyLine text="composio link linear" what="Composio Linear link command" />
      </StepBox>
      <FlowToggle checked={enabled} onChange={setEnabled} disabled={busy} label="Enable Linear ready-for-agent polling" />
      {enabled && <>
        <Label text="Linear Team ID (UUID)">
          <Input value={teamId} placeholder="ae431e16-..." disabled={busy} className={INPUT_CLASS}
            autoComplete="off" spellCheck={false} onChange={(e) => setTeamId(e.target.value)} />
        </Label>
        <Label text="Trigger Label ID (UUID)">
          <Input value={labelId} placeholder="7f523f34-..." disabled={busy} className={INPUT_CLASS}
            autoComplete="off" spellCheck={false} onChange={(e) => setLabelId(e.target.value)} />
        </Label>
        <Label text="Trigger Label name">
          <Input value={labelName} placeholder="ready-for-agent" disabled={busy} className={INPUT_CLASS}
            autoComplete="off" spellCheck={false} onChange={(e) => setLabelName(e.target.value)} />
        </Label>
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

  return <DialogShell title="7. Multi-agent prompts"
    description="Your persistent Flow Lead (lead.md) triages every trigger and delegates to worker chats following editable Markdown prompts: Chair plans, spawns Coder (code.complex) and Checker (checker) panes, runs independent Reviewer seats (review.check + review.deep) up to 3 rounds, and opens a Draft PR only after checks and review pass."
    busy={busy} onClose={onClose} failure={failure} footer={confirmReset ? <>
      <Button type="button" variant="outline" disabled={busy} onClick={() => setConfirmReset(false)}>Keep my edits</Button>
      <Button type="button" variant="outline" disabled={busy} className="text-failed hover:text-failed"
        onClick={() => void write(true)}>Overwrite all prompts</Button>
    </> : <>
      <Button type="button" variant="outline" disabled={busy} onClick={onClose}>Close</Button>
      <Button type="button" variant="outline" disabled={busy} onClick={() => setConfirmReset(true)}>Reset all defaults</Button>
      <Button type="button" disabled={busy} onClick={() => void write(false)}>{busy ? "Writing…" : "Write missing defaults"}</Button>
    </>}>
    <div className="grid gap-2">
      <p className="text-xs text-muted-foreground">Prompt folder (lead.md, slack-mention.md, linear-task.md, pr-review.md):</p>
      <CopyLine text={prefill.prompts_dir} what="prompts folder path" />
      {confirmReset && <p role="alert" className="text-xs text-failed">
        Overwriting replaces your local edits in lead.md, slack-mention.md, linear-task.md, and pr-review.md with Swarm defaults.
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

  return <DialogShell title="8. Install & start local Flow bridge"
    description={`Writes Swarm's bundled bridge.py, run-listener.sh, config.json, and missing prompt files, stores a random HMAC signing secret in macOS Keychain, and loads both local LaunchAgents (flow-composio-bridge on ${listenUrl} and flow-composio-listener).`}
    busy={busy} onClose={onClose} failure={failure} footer={<>
      <Button type="button" variant="outline" disabled={busy} onClick={onClose}>Cancel</Button>
      <Button type="button" variant="outline" disabled={busy} className="text-failed hover:text-failed"
        onClick={() => void run("bridge_uninstall")}>Stop & remove jobs</Button>
      <Button type="button" disabled={busy} onClick={() => void run("bridge_install")}>
        {busy ? "Installing…" : "Install & start"}
      </Button>
    </>}>
    <p className="text-xs text-muted-foreground">
      Triggered chats run as your normal macOS user in fresh git worktrees using your local tools. The prompt templates instruct every chat to open draft PRs and draft replies only and wait for your approval before merging or posting publicly.
    </p>
  </DialogShell>;
}
