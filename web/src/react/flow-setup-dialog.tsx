import { useState } from "react";
import { Button } from "../components/ui/button";
import { CopyLine, DialogShell, Field, SaveFooter, StepBox, SwitchRow, type StepProps } from "./flow-setup-shared";

function ComposioCliDialog({ busy, onClose, onCheck }: StepProps) {
  return <DialogShell title="1. Install and sign in to Composio"
    description="Flow depends on the Composio CLI to stream Slack channel mentions to your Mac and poll Linear without creating a Slack app, running a public server, or setting up Cloudflare tunnels."
    busy={busy} onClose={onClose} footer={<>
      <Button type="button" variant="outline" disabled={busy} onClick={onClose}>Close</Button>
      <Button type="button" disabled={busy} onClick={onCheck}>Check again</Button>
    </>}>
    <div className="grid gap-2.5">
      <StepBox n={1} title="Install the Composio CLI">
        <CopyLine text="curl -fsSL https://composio.dev/install | bash" what="Composio install command" />
      </StepBox>
      <StepBox n={2} title="Sign in (opens your browser)">
        <CopyLine text="composio login" what="Composio login command" />
      </StepBox>
      <StepBox n={3} title="Verify login">
        <CopyLine text="composio whoami" what="Composio whoami command" />
      </StepBox>
    </div>
  </DialogShell>;
}

function ComposioProjectDialog({ prefill, busy, submit, onClose }: StepProps) {
  const [projectName, setProjectName] = useState(prefill.composio_project);
  const [composioBin, setComposioBin] = useState(prefill.composio_bin);
  const [failure, setFailure] = useState<string | null>(null);
  const trimmedProject = projectName.trim();
  const triggerCmd = trimmedProject
    ? `composio dev triggers create SLACK_CHANNEL_MESSAGE_RECEIVED --project-name "${trimmedProject}"`
    : "composio dev triggers create SLACK_CHANNEL_MESSAGE_RECEIVED";

  async function save() {
    setFailure(null);
    const { error } = await submit({
      step: "composio_project",
      project_name: trimmedProject,
      composio_bin: composioBin.trim(),
    });
    if (error) setFailure(error); else onClose();
  }

  return <DialogShell title="2. Link Composio developer project & Slack trigger"
    description="Composio separates consumer connections (reading threads and sending your self-DM) from developer projects (streaming live triggers). Run all four commands in Terminal, then save the project name below."
    busy={busy} onClose={onClose} failure={failure} footer={<SaveFooter busy={busy} onClose={onClose} onSave={save} />}>
    <div className="grid gap-2.5">
      <StepBox n={1} title="Link or create your Composio developer project">
        <p className="text-xs text-muted-foreground">Run this in any folder and note the project name it prints.</p>
        <CopyLine text="composio dev init" what="composio dev init" />
      </StepBox>
      <StepBox n={2} title="Connect Slack for BOTH scopes (important)">
        <p className="text-xs text-muted-foreground">First connects thread reads + self-DM delivery; second connects live trigger streaming for your developer project.</p>
        <CopyLine text="composio link slack" what="consumer Slack link" />
        <CopyLine text="composio dev connected-accounts link slack" what="developer Slack link" />
      </StepBox>
      <StepBox n={3} title="Create the channel-mention trigger (do NOT pick DM trigger)">
        <p className="text-xs text-muted-foreground">If prompted for config JSON, keep bot messages off: {"{\"is_bot_message\":false}"}.</p>
        <CopyLine text={triggerCmd} what="Slack trigger create command" />
      </StepBox>
      <Field label="Composio developer project name" value={projectName}
        placeholder="my_workspace_first_project" disabled={busy} onChange={setProjectName} />
      <Field label="Composio CLI path (optional; leave default if on PATH)" value={composioBin}
        placeholder="~/.local/bin/composio" disabled={busy} onChange={setComposioBin} />
    </div>
  </DialogShell>;
}

function WorkspaceDialog({ prefill, busy, submit, onClose }: StepProps) {
  const [projectCwd, setProjectCwd] = useState(prefill.project_cwd);
  const [repo, setRepo] = useState(prefill.repo);
  const [baseBranch, setBaseBranch] = useState(prefill.base_branch);
  const [slackRole, setSlackRole] = useState(prefill.slack_role);
  const [linearRole, setLinearRole] = useState(prefill.linear_role);
  const [githubRole, setGithubRole] = useState(prefill.github_role);
  const [failure, setFailure] = useState<string | null>(null);

  async function save() {
    setFailure(null);
    const { error } = await submit({
      step: "workspace",
      project_cwd: projectCwd.trim(),
      repo: repo.trim(),
      base_branch: baseBranch.trim(),
      slack_role: slackRole.trim() || prefill.slack_role,
      linear_role: linearRole.trim() || prefill.linear_role,
      github_role: githubRole.trim() || prefill.github_role,
    });
    if (error) setFailure(error); else onClose();
  }

  return <DialogShell title="3. Target workspace & Swarm roles"
    description="The persistent Flow Lead chat runs in this checkout and triages every trigger (skip, follow up an existing chat, reply to your self-DM, or spawn a fresh worktree chat). Chair roles resolve through your Swarm role profiles and fallback runners automatically."
    busy={busy} onClose={onClose} failure={failure} footer={<SaveFooter busy={busy} onClose={onClose} onSave={save} />}>
    <div className="grid gap-2.5">
      <Field label="Target Swarm checkout folder (absolute path)" value={projectCwd}
        placeholder="/path/to/work/repo/wt/develop" disabled={busy} onChange={setProjectCwd} />
      <Field label="GitHub repository (owner/repo)" value={repo}
        placeholder="org/repo" disabled={busy} onChange={setRepo} />
      <Field label="Base branch for Draft PRs and PR diffs" value={baseBranch}
        placeholder={prefill.base_branch} disabled={busy} onChange={setBaseBranch} />
      <div className="grid gap-2 sm:grid-cols-3">
        <Field label="Lead & Slack role" value={slackRole}
          placeholder={prefill.slack_role} disabled={busy} onChange={setSlackRole} />
        <Field label="Linear Chair role" value={linearRole}
          placeholder={prefill.linear_role} disabled={busy} onChange={setLinearRole} />
        <Field label="PR review Chair role" value={githubRole}
          placeholder={prefill.github_role} disabled={busy} onChange={setGithubRole} />
      </div>
    </div>
  </DialogShell>;
}

function SlackDialog({ prefill, busy, submit, onClose }: StepProps) {
  const [enabled, setEnabled] = useState(prefill.slack_enabled);
  const [teamId, setTeamId] = useState(prefill.slack_team_id);
  const [workspaceUrl, setWorkspaceUrl] = useState(prefill.slack_workspace_url);
  const [userId, setUserId] = useState(prefill.slack_user_id);
  const [mentionNames, setMentionNames] = useState(prefill.slack_mention_names);
  const [draftDmId, setDraftDmId] = useState(prefill.slack_draft_dm_channel_id);
  const [ignoreOwn, setIgnoreOwn] = useState(prefill.slack_ignore_own_messages);
  const [failure, setFailure] = useState<string | null>(null);
  const [info, setInfo] = useState<string | null>(null);

  async function autodetect() {
    setFailure(null);
    setInfo(null);
    const { error, result } = await submit({ step: "slack_autodetect" });
    if (error) { setFailure(error); return; }

    const d = result?.report?.detected;
    if (d) {
      if (d.team_id) setTeamId(d.team_id);
      if (d.workspace_url) setWorkspaceUrl(d.workspace_url);
      if (d.user_id) setUserId(d.user_id);
      if (d.mention_name && !mentionNames.trim()) setMentionNames(d.mention_name);
      if (d.draft_dm_channel_id) setDraftDmId(d.draft_dm_channel_id);
    }
    if (result?.report?.notice) setInfo(result.report.notice);
  }

  async function save() {
    setFailure(null);
    const { error } = await submit({
      step: "slack",
      enabled,
      team_id: teamId.trim(),
      workspace_url: workspaceUrl.trim(),
      user_id: userId.trim(),
      mention_names: mentionNames.split(",").map((s) => s.trim()).filter(Boolean),
      draft_dm_channel_id: draftDmId.trim(),
      ignore_own_messages: ignoreOwn,
    });
    if (error) setFailure(error); else onClose();
  }

  return <DialogShell title="4. Slack channel mentions & private self-DM"
    description="Flow listens only to channel messages mentioning your Slack user ID or name (never DMs), and delivers drafts privately to your own self-DM."
    busy={busy} onClose={onClose} failure={failure} info={info} footer={<SaveFooter busy={busy} onClose={onClose} onSave={save} />}>
    <div className="grid gap-2.5">
      <SwitchRow checked={enabled} onChange={setEnabled} disabled={busy} testid="flow-slack-enabled"
        label="Enable Slack channel mention intake" />
      {enabled && <>
        <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border px-3 py-2">
          <p className="text-xs text-muted-foreground">Already ran <code>composio link slack</code>? Fill these IDs automatically.</p>
          <Button type="button" size="sm" variant="outline" disabled={busy} onClick={() => {
            // autodetect handles errors into local failure state.
            void autodetect();
          }}>{busy ? "Detecting…" : "Auto-detect from Composio"}</Button>
        </div>
        <div className="grid gap-2 sm:grid-cols-2">
          <Field label="Slack Team ID (starts with T)" value={teamId}
            placeholder="T0123456789" disabled={busy} onChange={setTeamId} />
          <Field label="Your Slack User ID (starts with U)" value={userId}
            placeholder="U0123456789" disabled={busy} onChange={setUserId} />
        </div>
        <Field label="Slack workspace URL" type="url" value={workspaceUrl}
          placeholder="https://yourteam.slack.com" disabled={busy} onChange={setWorkspaceUrl} />
        <div className="grid gap-2 sm:grid-cols-2">
          <Field label="Mention keywords (comma separated)" value={mentionNames}
            placeholder="alex, alexander" disabled={busy} onChange={setMentionNames} />
          <Field label="Private self-DM channel ID (starts with D)" value={draftDmId}
            placeholder="D0123456789" disabled={busy} onChange={setDraftDmId} />
        </div>
        <SwitchRow checked={ignoreOwn} onChange={setIgnoreOwn} disabled={busy} testid="flow-slack-ignore-own"
          label="Ignore channel messages I send myself" />
      </>}
    </div>
  </DialogShell>;
}

function GithubDialog({ prefill, busy, submit, onClose }: StepProps) {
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
    description={`Uses your local GitHub CLI (gh) to poll PRs where your review is requested or you are assigned every ${prefill.github_poll_interval_secs} s. Each unseen PR head goes to the Flow Lead, which skips duplicates, follows up an existing chat, or spawns a worktree chat running /swarm:code-review walk and stops before posting anything to GitHub.`}
    busy={busy} onClose={onClose} failure={failure} footer={<SaveFooter busy={busy} onClose={onClose} onSave={save} />}>
    <div className="grid gap-2.5">
      <StepBox n={1} title="Ensure GitHub CLI is installed and signed in">
        <CopyLine text="brew install gh && gh auth login" what="GitHub CLI login command" />
      </StepBox>
      <SwitchRow checked={enabled} onChange={setEnabled} disabled={busy} testid="flow-github-enabled"
        label="Enable GitHub PR review intake" />
      {enabled && <>
        <Field label="GitHub username (leave blank to auto-detect from gh)" value={username}
          placeholder="your-github-handle" disabled={busy} onChange={setUsername} />
        <SwitchRow checked={reviewReq} onChange={setReviewReq} disabled={busy} testid="flow-github-review"
          label="Trigger when review is requested (review-requested:@me)" />
        <SwitchRow checked={assigned} onChange={setAssigned} disabled={busy} testid="flow-github-assigned"
          label="Trigger when assigned to PR (assignee:@me)" />
      </>}
    </div>
  </DialogShell>;
}

function LinearDialog({ prefill, busy, submit, onClose }: StepProps) {
  const [enabled, setEnabled] = useState(prefill.linear_enabled);
  const [teamId, setTeamId] = useState(prefill.linear_team_id);
  const [labelId, setLabelId] = useState(prefill.linear_label_id);
  const [labelName, setLabelName] = useState(prefill.linear_label_name);
  const [failure, setFailure] = useState<string | null>(null);

  async function save() {
    setFailure(null);
    const { error } = await submit({
      step: "linear",
      enabled,
      team_id: teamId.trim(),
      label_id: labelId.trim(),
      label_name: labelName.trim(),
    });
    if (error) setFailure(error); else onClose();
  }

  return <DialogShell title="6. Linear ticket intake (optional)"
    description={`Polls your Linear team every ${prefill.linear_poll_interval_secs} s via Composio for issues carrying a trigger label. Read-only on Linear, and requires no Linear admin role or public webhook.`}
    busy={busy} onClose={onClose} failure={failure} footer={<SaveFooter busy={busy} onClose={onClose} onSave={save} />}>
    <div className="grid gap-2.5">
      <StepBox n={1} title="Connect Linear in Composio">
        <CopyLine text="composio link linear" what="Composio Linear link command" />
      </StepBox>
      <SwitchRow checked={enabled} onChange={setEnabled} disabled={busy} testid="flow-linear-enabled"
        label="Enable Linear label polling" />
      {enabled && <>
        <Field label="Linear Team ID (UUID)" value={teamId}
          placeholder="ae431e16-..." disabled={busy} onChange={setTeamId} />
        <Field label="Trigger Label ID (UUID)" value={labelId}
          placeholder="7f523f34-..." disabled={busy} onChange={setLabelId} />
        <Field label="Trigger Label name (leave blank for server default)" value={labelName}
          placeholder={prefill.linear_label_name} disabled={busy} onChange={setLabelName} />
      </>}
    </div>
  </DialogShell>;
}

function PromptsDialog({ prefill, busy, submit, onClose }: StepProps) {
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
      <p className="text-xs text-muted-foreground">Prompt folder (lead.md, slack-mention.md, linear-task.md, pr-review.md):</p>
      <CopyLine text={prefill.prompts_dir} what="prompts folder path" />
      {confirmReset && <p role="alert" className="text-xs text-failed">
        Overwriting replaces your local edits in lead.md, slack-mention.md, linear-task.md, and pr-review.md with Swarm defaults.
      </p>}
    </div>
  </DialogShell>;
}

function BridgeDialog({ listenUrl, busy, submit, onClose }: StepProps) {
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

export function SetupDialog(props: StepProps & { step: string }) {
  switch (props.step) {
    case "composio_cli": return <ComposioCliDialog {...props} />;
    case "composio_project": return <ComposioProjectDialog {...props} />;
    case "workspace": return <WorkspaceDialog {...props} />;
    case "slack": return <SlackDialog {...props} />;
    case "github": return <GithubDialog {...props} />;
    case "linear": return <LinearDialog {...props} />;
    case "prompts": return <PromptsDialog {...props} />;
    case "bridge_install": return <BridgeDialog {...props} />;
    default: return null;
  }
}
