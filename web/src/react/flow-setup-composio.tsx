import { useState } from "react";
import { Button } from "../components/ui/button";
import { CopyLine, DialogShell, Field, SaveFooter, splitCsv, StepBox, SwitchRow, type StepProps } from "./flow-setup-shared";

export function ComposioCliDialog({ busy, onClose, onCheck }: StepProps) {
  return <DialogShell title="1. Install and sign in to Composio"
    description="Flow depends on the Composio CLI to stream Slack channel mentions to your Mac and poll Slack alert channels and Linear without creating a Slack app, running a public server, or setting up Cloudflare tunnels."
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

export function ComposioProjectDialog({ prefill, busy, submit, onClose }: StepProps) {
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
    description="Composio separates consumer connections (reading threads and sending Slack replies) from developer projects (streaming live triggers). Run all four commands in Terminal, then save the project name below."
    busy={busy} onClose={onClose} failure={failure} footer={<SaveFooter busy={busy} onClose={onClose} onSave={save} />}>
    <div className="grid gap-2.5">
      <StepBox n={1} title="Link or create your Composio developer project">
        <p className="text-xs text-muted-foreground">Run this in any folder and note the project name it prints.</p>
        <CopyLine text="composio dev init" what="composio dev init" />
      </StepBox>
      <StepBox n={2} title="Connect Slack for BOTH scopes (important)">
        <p className="text-xs text-muted-foreground">The first connection lets Flow read threads and send Slack replies. The second streams live triggers for your developer project.</p>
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

export function SlackDialog({ prefill, busy, submit, onClose }: StepProps) {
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
      mention_names: splitCsv(mentionNames),
      draft_dm_channel_id: draftDmId.trim(),
      ignore_own_messages: ignoreOwn,
    });
    if (error) setFailure(error); else onClose();
  }

  return <DialogShell title="4. Slack channel mentions & private self-DM"
    description="This trigger listens for your Slack user ID or name in channels, never in DMs. Flow sends mention drafts to your private self-DM. Set up alert monitoring separately."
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
      channel_ids: splitCsv(channelIds),
      include_patterns: splitCsv(includePatterns),
      exclude_patterns: splitCsv(excludePatterns),
      reply_in_thread: replyInThread,
    });
    if (error) setFailure(error); else onClose();
  }

  return <DialogShell title="7. Slack monitoring channels (optional)"
    description={`Flow uses Composio to check Slack channels for alerts, including bot messages and Slack blocks. Configured poll interval: ${prefill.monitor_poll_interval_secs} s. Flow investigates the root cause and can open a Draft PR after checks and review pass. With automatic replies on, Flow posts findings in the alert thread. Otherwise, it sends them to your self-DM.`}
    busy={busy} onClose={onClose} failure={failure} footer={<SaveFooter busy={busy} onClose={onClose} onSave={save} />}>
    <div className="grid gap-2.5">
      <SwitchRow checked={enabled} onChange={setEnabled} disabled={busy} testid="flow-monitor-enabled"
        label="Enable Slack monitoring channel RCA intake" />
      {enabled && <>
        <Field label="Slack channel IDs (comma separated, starts with C)" value={channelIds}
          placeholder="C0123456789" disabled={busy} onChange={setChannelIds} />
        <div className="grid gap-2 sm:grid-cols-2">
          <Field label="Include keywords (comma separated; blank matches all)" value={includePatterns}
            placeholder="alert, spike" disabled={busy} onChange={setIncludePatterns} />
          <Field label="Exclude keywords (optional, comma separated)" value={excludePatterns}
            placeholder="recovered, still firing" disabled={busy} onChange={setExcludePatterns} />
        </div>
        <SwitchRow checked={replyInThread} onChange={setReplyInThread} disabled={busy} testid="flow-monitor-reply-thread"
          label="Auto-post RCA findings in the alert's Slack thread (Needs input stays in self-DM)" />
      </>}
    </div>
  </DialogShell>;
}

export function LinearDialog({ prefill, busy, submit, onClose }: StepProps) {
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
