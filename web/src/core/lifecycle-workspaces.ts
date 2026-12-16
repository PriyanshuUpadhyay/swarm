// Archive, Remove worktree and Prune for one workspace row (ADR 0055, ADR 0142).

import type { App } from "./app";
import { message } from "./app-types";
import { plural } from "./count";

type Impact = {
  liveAgents: number;
  confirmationRequired: boolean;
  dirtyFiles: string[];
  ignoredCount: number;
  firstIgnoredPath: string | null;
  canDelete: boolean;
  deleteBlocker: string | null;
  prunePaths: string[];
};

async function impact(app: App, workspace: string): Promise<Impact | null> {
  try {
    return await app.api.get<Impact>("/api/workspace/impact", { workspace });
  } catch (err) {
    app.notice(message(err), true);
    return null;
  }
}

/** Archive asks only while agents run, as Swift does. It keeps the folder and frees no disk, and
 *  says so; Remove worktree frees the disk (ADR 0055). */
export async function archiveWorkspace(app: App, workspace: string) {
  const found = await impact(app, workspace);
  if (!found) return;
  const kept = "The folder stays on disk. Remove worktree frees its space.";
  const run = async () => {
    await app.api.post("/api/workspace/archive", { workspace });
    app.notice(`Archived. ${kept}`);
  };
  if (!found.confirmationRequired) return void app.life.runAction(run, workspace);
  void app.life.ask({
    title: "Archive workspace?",
    body: `${plural(found.liveAgents, "agent", false)} still running. Archiving stops them. ${kept}`,
    action: "Archive Workspace",
    run: async () => {
      await run();
      app.navigation.leaveWorkspace(workspace);
    },
  });
}

export async function deleteWorkspace(app: App, workspace: string) {
  const found = await impact(app, workspace);
  if (!found) return;
  if (!found.canDelete) return app.notice(found.deleteBlocker ?? "This worktree cannot be removed.", true);
  const lines = [
    `Remove the worktree folder at ${workspace}? You can reopen a local branch with Existing branch. A detached worktree has no local branch to reopen. Swarm checks for uncommitted changes and unpushed commits.`,
  ];
  if (found.confirmationRequired) lines.push(`${plural(found.liveAgents, "agent", false)} still running. Removing stops them before the folder goes.`);
  if (found.ignoredCount) lines.push(`${plural(found.ignoredCount, "ignored file", false)} will be deleted too, such as ${found.firstIgnoredPath}.`);
  if (found.deleteBlocker) lines.push(found.deleteBlocker);
  void app.life.ask({
    title: "Remove worktree?",
    body: lines.join("\n\n"),
    action: "Remove Worktree",
    blocked: found.deleteBlocker !== null,
    cancelFirst: true,
    run: async () => {
      await app.api.post("/api/workspace/delete", { workspace });
      app.navigation.leaveWorkspace(workspace);
    },
  });
}

export async function pruneWorkspace(app: App, workspace: string, project: string) {
  const found = await impact(app, workspace);
  if (!found) return;
  void app.life.ask({
    title: "Prune missing worktrees?",
    body: `Prune removes the worktree records for these missing folders in ${project}:\n\n${found.prunePaths.join("\n")}`,
    action: "Prune",
    run: () => app.api.post("/api/workspace/prune", { workspace }),
  });
}
