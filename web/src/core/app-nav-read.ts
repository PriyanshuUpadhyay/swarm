import type { App } from "./app";
import { navRows, shareTree, type Tabs } from "./nav";

export type NavRead = { workspace: string; writeSeq: number; navSeq: number };

const CLOSE_READ_TIMEOUT_MS = 5_000;

/** Reads the tree and strip, with the sequences that show whether the strip is still fresh. */
export async function loadNav(app: App): Promise<NavRead | null> {
  const seq = app.writeSeq;
  const navSeq = app.navSeq;
  const name = app.draft.treeName;
  const workspace = app.draft.workspace;
  const [tree, archivedTree, tabs] = await Promise.all([
    app.api.tree("workspaces"),
    name === "archived" ? app.api.tree("archived") : null,
    // An unknown workspace is a 404; the strip stays empty.
    workspace ? app.api.tabs(workspace).catch(() => null) : null,
  ]);

  if (name !== app.draft.treeName) return null;
  // A write that landed while these were in flight holds the newer revision and folds.
  if (app.writing === 0 && seq === app.writeSeq) {
    // A busy store can serve the very revision that caused a conflict.
    if (!tree.choicesError) app.revision = tree.revision;
    app.folds.clear();
  }

  app.draft.tree = shareTree(app.draft.tree, tree);
  if (archivedTree) app.archivedTree = shareTree(app.archivedTree, archivedTree);
  if (tabs && workspace === app.draft.workspace) app.draft.tabs = tabs.view;
  app.draft.rows = navRows(app.draft.treeName === "archived" ? app.archivedTree : app.draft.tree, app.folds);
  return tabs ? { workspace: tabs.view.workspace, writeSeq: seq, navSeq } : null;
}

export async function readCloseStrip(app: App, workspace: string): Promise<Tabs | null> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([
      app.api.tabs(workspace).then((tabs) => tabs.view),
      // A stalled strip read must release the close queue.
      new Promise<null>((resolve) => { timer = setTimeout(() => resolve(null), CLOSE_READ_TIMEOUT_MS); }),
    ]);
  } catch {
    return null;
  } finally {
    clearTimeout(timer);
  }
}
