import { useRef, useState } from "react";
import { CopyLine, DialogShell, Field, SaveFooter, StepBox, SwitchRow, type StepProps } from "./flow-setup-shared";

function parseWholeNumber(value: string): number | null {
  if (!/^\d+$/.test(value)) return null;
  const parsed = Number(value);
  return Number.isSafeInteger(parsed) ? parsed : null;
}

export function WorkspaceDialog({ prefill, busy, submit, onClose }: StepProps) {
  const [projectCwd, setProjectCwd] = useState(prefill.project_cwd);
  const [repo, setRepo] = useState(prefill.repo);
  const [baseBranch, setBaseBranch] = useState(prefill.base_branch);
  const [slackRole, setSlackRole] = useState(prefill.slack_role);
  const [monitorRole, setMonitorRole] = useState(prefill.monitor_role);
  const [linearRole, setLinearRole] = useState(prefill.linear_role);
  const [githubRole, setGithubRole] = useState(prefill.github_role);
  const [maxConcurrent, setMaxConcurrent] = useState(String(prefill.max_concurrent_chats));
  const [failure, setFailure] = useState<string | null>(null);

  const maxInput = useRef<HTMLInputElement>(null);
  const [validateMax, setValidateMax] = useState(false);
  const parsedMax = parseWholeNumber(maxConcurrent);

  async function save() {
    setFailure(null);
    if (parsedMax === null) {
      setValidateMax(true);
      maxInput.current?.focus();
      return;
    }

    const { error } = await submit({
      step: "workspace",
      project_cwd: projectCwd.trim(),
      repo: repo.trim(),
      base_branch: baseBranch.trim(),
      slack_role: slackRole.trim() || prefill.slack_role,
      monitor_role: monitorRole.trim() || prefill.monitor_role,
      linear_role: linearRole.trim() || prefill.linear_role,
      github_role: githubRole.trim() || prefill.github_role,
      max_concurrent_chats: parsedMax,
    });

    if (error) setFailure(error); else onClose();
  }

  return <DialogShell title="3. Target workspace & Swarm roles"
    description="Deterministic Flow rules route triggers to fresh worktree chats in this checkout or follow up existing chats. Chair roles resolve through your Swarm role profiles and fallback runners automatically."
    busy={busy} onClose={onClose} failure={failure} footer={<SaveFooter busy={busy} onClose={onClose} onSave={save} />}>
    <div className="grid gap-2.5">
      <Field label="Target Swarm checkout folder (absolute path)" value={projectCwd}
        placeholder="/path/to/work/repo/wt/develop" disabled={busy} onChange={setProjectCwd} />
      <Field label="GitHub repository (owner/repo)" value={repo}
        placeholder="org/repo" disabled={busy} onChange={setRepo} />
      <div className="grid gap-2 sm:grid-cols-2">
        <Field label="Base branch for Draft PRs and PR diffs" value={baseBranch}
          placeholder={prefill.base_branch} disabled={busy} onChange={setBaseBranch} />
        <Field label="Max concurrent Flow chats (0 = unlimited)" type="number" value={maxConcurrent}
          name="max_concurrent_chats" ref={maxInput}
          error={validateMax && parsedMax === null ? "Max concurrent chats must be a whole number (0 for unlimited)." : undefined}
          placeholder={String(prefill.max_concurrent_chats)} disabled={busy} onChange={setMaxConcurrent} />
      </div>
      <div className="grid gap-2 sm:grid-cols-2">
        <Field label="Slack Chair role" value={slackRole}
          placeholder={prefill.slack_role} disabled={busy} onChange={setSlackRole} />
        <Field label="Monitor RCA Chair role" value={monitorRole}
          placeholder={prefill.monitor_role} disabled={busy} onChange={setMonitorRole} />
        <Field label="Linear Chair role" value={linearRole}
          placeholder={prefill.linear_role} disabled={busy} onChange={setLinearRole} />
        <Field label="PR review Chair role" value={githubRole}
          placeholder={prefill.github_role} disabled={busy} onChange={setGithubRole} />
      </div>
    </div>
  </DialogShell>;
}

export function GithubDialog({ prefill, busy, submit, onClose }: StepProps) {
  const [enabled, setEnabled] = useState(prefill.github_enabled);
  const [username, setUsername] = useState(prefill.github_username);
  const [reviewReq, setReviewReq] = useState(prefill.github_trigger_on_review_requested);
  const [assigned, setAssigned] = useState(prefill.github_trigger_on_assigned);
  const [ignoreDrafts, setIgnoreDrafts] = useState(prefill.github_ignore_drafts);
  const [ignoreReleasePrs, setIgnoreReleasePrs] = useState(prefill.github_ignore_release_prs);
  const [debounceSecs, setDebounceSecs] = useState(String(prefill.github_debounce_secs));
  const [failure, setFailure] = useState<string | null>(null);

  const debounceInput = useRef<HTMLInputElement>(null);
  const [validateDebounce, setValidateDebounce] = useState(false);
  const parsedDebounce = parseWholeNumber(debounceSecs);

  async function save() {
    setFailure(null);
    if (parsedDebounce === null) {
      setValidateDebounce(true);
      debounceInput.current?.focus();
      return;
    }

    const { error } = await submit({
      step: "github",
      enabled,
      username: username.trim(),
      trigger_on_review_requested: reviewReq,
      trigger_on_assigned: assigned,
      ignore_drafts: ignoreDrafts,
      ignore_release_prs: ignoreReleasePrs,
      debounce_secs: parsedDebounce,
    });

    if (error) setFailure(error); else onClose();
  }

  return <DialogShell title="5. GitHub PR code review intake"
    description={`Uses your local GitHub CLI (gh) to poll PRs where your review is requested or you are assigned every ${prefill.github_poll_interval_secs} s. Deterministic rules skip Draft and release PRs, debounce rapid pushes, follow up existing PR chats, or spawn a worktree chat running /swarm:code-review walk and stop before posting anything to GitHub.`}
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
        <SwitchRow checked={ignoreDrafts} onChange={setIgnoreDrafts} disabled={busy} testid="flow-github-ignore-drafts"
          label="Skip Draft PRs until marked ready for review" />
        <SwitchRow checked={ignoreReleasePrs} onChange={setIgnoreReleasePrs} disabled={busy} testid="flow-github-ignore-release"
          label="Skip release and fast-forward PRs (develop/main/FF)" />
      </>}
      {(enabled || validateDebounce) && <Field label="Debounce rapid PR pushes (seconds, 0 = off)" type="number" value={debounceSecs}
        name="github_debounce_secs" ref={debounceInput}
        error={validateDebounce && parsedDebounce === null ? "PR debounce seconds must be a whole number (0 to disable)." : undefined}
        placeholder={String(prefill.github_debounce_secs)} disabled={busy} onChange={setDebounceSecs} />}
    </div>
  </DialogShell>;
}
