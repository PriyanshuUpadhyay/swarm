import { ApiError } from "./api";
import type { App } from "./app";
import { message } from "./app-types";
import { workspaceRow, workspaceSection, type ChoiceOp } from "./nav";

/** The queue orders expansion before opening and selecting the tab, and reports refusals. */
export function saveOpen(app: App, workspace: string, chat: string, moved: boolean, history: boolean) {
  const tree = app.draft.tree;
  const project = workspaceRow(tree, workspace)?.projectPath;
  const section = workspaceSection(tree?.sections ?? [], workspace, project);
  if (moved && section && !section.expanded) void app.navigation.choose({ op: "expand", id: section.collapseId });
  void app.navigation.choose({ op: "open_tab", workspace, chat });
  void app.navigation.choose({ op: "selected_chat", workspace, chat, recording_history: history });
}

/** Writes one owner choice after the writes before it, on the newest revision. A refused write
 *  (a stale revision from another writer, or a bad target) shows its error and reloads the tree;
 *  nothing retries, so a choice never lands on a state the owner did not see. */
export function writeChoice(app: App, op: ChoiceOp): Promise<boolean> {
  const hadRevision = app.revision !== null;
  app.writing++;

  const run = app.writes.then(async () => {
    try {
      if (app.revision === null) {
        // A conflict already refused and reported all choices queued on that revision.
        if (hadRevision) return false;
        const tree = app.draft.tree;
        throw new Error(tree?.choicesError ?? (tree ? "Choices are reloading. Try again." : "The sidebar has not loaded yet."));
      }

      const done = await app.api.choice(app.revision, op);
      app.revision = done.revision;
      app.writeSeq++;
      return true;
    } catch (err) {
      const stale = err instanceof ApiError && err.status === 409;
      if (stale) {
        app.choiceConflicts++;
        app.revision = null;
        app.writeSeq++; // A read started before the conflict cannot restore the stale revision.
      }

      app.folds.clear();
      app.sidebar.rebuildRows();
      app.notice(
        stale ? "Your choices changed elsewhere. Pending changes were not saved. Try again after the list reloads." : message(err),
        true,
      );

      // refreshSnapshot reports its own errors. Recovery waits until the queue drains.
      if (app.revision !== null) void app.navigation.refreshSnapshot();
      return false;
    } finally {
      app.writing--;
      // Wait for all writes before loading a revision. refreshSnapshot reports errors.
      if (!app.writing && (app.revision === null || app.navigation.refreshAfterWrites)) {
        app.navigation.refreshAfterWrites = false;
        void app.navigation.refreshSnapshot();
      }
    }
  });
  app.writes = run;
  return run;
}
