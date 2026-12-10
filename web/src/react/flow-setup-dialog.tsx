import { useState } from "react";
import { Button } from "../components/ui/button";
import { Input } from "../components/ui/input";
import { Label } from "./lifecycle-shared";
import {
  BridgeDialog,
  CopyLine,
  DialogShell,
  FlowToggle,
  GithubDialog,
  INPUT_CLASS,
  LinearDialog,
  PromptsDialog,
  StepBox,
  type StepProps,
} from "./flow-setup-steps";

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
    busy={busy} onClose={onClose} failure={failure} footer={<>
      <Button type="button" variant="outline" disabled={busy} onClick={onClose}>Cancel</Button>
      <Button type="button" disabled={busy} onClick={() => void save()}>{busy ? "Saving…" : "Save"}</Button>
    </>}>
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
      <Label text="Composio developer project name">
        <Input value={projectName} placeholder="my_workspace_first_project" disabled={busy} className={INPUT_CLASS}
          autoComplete="off" spellCheck={false} onChange={(e) => setProjectName(e.target.value)} />
      </Label>
      <Label text="Composio CLI path (optional; leave default if on PATH)">
        <Input value={composioBin} placeholder="~/.local/bin/composio" disabled={busy} className={INPUT_CLASS}
          autoComplete="off" spellCheck={false} onChange={(e) => setComposioBin(e.target.value)} />
      </Label>
    </div>
  </DialogShell>;
}

function WorkspaceDialog({ prefill, busy, submit, onClose }: StepProps) {
  const [projectCwd, setProjectCwd] = useState(prefill.project_cwd);
  const [repo, setRepo] = useState(prefill.repo);
  const [baseBranch, setBaseBranch] = useState(prefill.base_branch || "main");
  const [slackRole, setSlackRole] = useState(prefill.slack_role || "chat");
  const [linearRole, setLinearRole] = useState(prefill.linear_role || "build");
  const [githubRole, setGithubRole] = useState(prefill.github_role || "chat");
  const [failure, setFailure] = useState<string | null>(null);

  async function save() {
    setFailure(null);
    const { error } = await submit({
      step: "workspace",
      project_cwd: projectCwd.trim(),
      repo: repo.trim(),
      base_branch: baseBranch.trim(),
      slack_role: slackRole.trim() || "chat",
      linear_role: linearRole.trim() || "build",
      github_role: githubRole.trim() || "chat",
    });
    if (error) setFailure(error); else onClose();
  }

  return <DialogShell title="3. Target workspace & Swarm roles"
    description="Every Flow trigger opens a new Swarm chat on a fresh worktree created from this checkout. Chair roles resolve through your Swarm role profiles and fallback runners automatically."
    busy={busy} onClose={onClose} failure={failure} footer={<>
      <Button type="button" variant="outline" disabled={busy} onClick={onClose}>Cancel</Button>
      <Button type="button" disabled={busy} onClick={() => void save()}>{busy ? "Saving…" : "Save"}</Button>
    </>}>
    <div className="grid gap-2.5">
      <Label text="Target Swarm checkout folder (absolute path)">
        <Input value={projectCwd} placeholder="/path/to/work/repo/wt/develop" disabled={busy} className={INPUT_CLASS}
          autoComplete="off" spellCheck={false} onChange={(e) => setProjectCwd(e.target.value)} />
      </Label>
      <Label text="GitHub repository (owner/repo)">
        <Input value={repo} placeholder="org/repo" disabled={busy} className={INPUT_CLASS}
          autoComplete="off" spellCheck={false} onChange={(e) => setRepo(e.target.value)} />
      </Label>
      <Label text="Base branch for Draft PRs and PR diffs">
        <Input value={baseBranch} placeholder="develop" disabled={busy} className={INPUT_CLASS}
          autoComplete="off" spellCheck={false} onChange={(e) => setBaseBranch(e.target.value)} />
      </Label>
      <div className="grid gap-2 sm:grid-cols-3">
        <Label text="Slack Chair role">
          <Input value={slackRole} placeholder="chat" disabled={busy} className={INPUT_CLASS}
            autoComplete="off" spellCheck={false} onChange={(e) => setSlackRole(e.target.value)} />
        </Label>
        <Label text="Linear Chair role">
          <Input value={linearRole} placeholder="build" disabled={busy} className={INPUT_CLASS}
            autoComplete="off" spellCheck={false} onChange={(e) => setLinearRole(e.target.value)} />
        </Label>
        <Label text="PR review Chair role">
          <Input value={githubRole} placeholder="chat" disabled={busy} className={INPUT_CLASS}
            autoComplete="off" spellCheck={false} onChange={(e) => setGithubRole(e.target.value)} />
        </Label>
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
    busy={busy} onClose={onClose} failure={failure} info={info} footer={<>
      <Button type="button" variant="outline" disabled={busy} onClick={onClose}>Cancel</Button>
      <Button type="button" disabled={busy} onClick={() => void save()}>{busy ? "Saving…" : "Save"}</Button>
    </>}>
    <div className="grid gap-2.5">
      <FlowToggle checked={enabled} onChange={setEnabled} disabled={busy} label="Enable Slack channel mention intake" />
      {enabled && <>
        <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border px-3 py-2">
          <p className="text-xs text-muted-foreground">Already ran <code>composio link slack</code>? Fill these IDs automatically.</p>
          <Button type="button" size="sm" variant="outline" disabled={busy} onClick={() => void autodetect()}>
            {busy ? "Detecting…" : "Auto-detect from Composio"}
          </Button>
        </div>
        <div className="grid gap-2 sm:grid-cols-2">
          <Label text="Slack Team ID (starts with T)">
            <Input value={teamId} placeholder="T0123456789" disabled={busy} className={INPUT_CLASS}
              autoComplete="off" spellCheck={false} onChange={(e) => setTeamId(e.target.value)} />
          </Label>
          <Label text="Your Slack User ID (starts with U)">
            <Input value={userId} placeholder="U0123456789" disabled={busy} className={INPUT_CLASS}
              autoComplete="off" spellCheck={false} onChange={(e) => setUserId(e.target.value)} />
          </Label>
        </div>
        <Label text="Slack workspace URL">
          <Input type="url" value={workspaceUrl} placeholder="https://yourteam.slack.com" disabled={busy} className={INPUT_CLASS}
            autoComplete="off" spellCheck={false} onChange={(e) => setWorkspaceUrl(e.target.value)} />
        </Label>
        <div className="grid gap-2 sm:grid-cols-2">
          <Label text="Mention keywords (comma separated)">
            <Input value={mentionNames} placeholder="alex, alexander" disabled={busy} className={INPUT_CLASS}
              autoComplete="off" spellCheck={false} onChange={(e) => setMentionNames(e.target.value)} />
          </Label>
          <Label text="Private self-DM channel ID (starts with D)">
            <Input value={draftDmId} placeholder="D0123456789" disabled={busy} className={INPUT_CLASS}
              autoComplete="off" spellCheck={false} onChange={(e) => setDraftDmId(e.target.value)} />
          </Label>
        </div>
        <FlowToggle checked={ignoreOwn} onChange={setIgnoreOwn} disabled={busy} label="Ignore channel messages I send myself" />
      </>}
    </div>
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
