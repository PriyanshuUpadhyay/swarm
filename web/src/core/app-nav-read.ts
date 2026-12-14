import type { App } from "./app";
import { shareTree, type Tabs } from "./nav";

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
    // A cached read can confirm the current revision, never restore a rejected one.
    if (!tree.choicesError) app.revision = tree.revision;
    else if (tree.revision !== app.revision) app.revision = null;
    app.folds.clear();
  }

  app.draft.tree = shareTree(app.draft.tree, tree);
  if (archivedTree) app.archivedTree = shareTree(app.archivedTree, archivedTree);
  if (tabs && workspace === app.draft.workspace) app.draft.tabs = tabs.view;
  app.sidebar.rebuildRows();
  return tabs ? { workspace: tabs.view.workspace, writeSeq: seq, navSeq } : null;
}

/** The catalog names the latest session. A link can name an earlier one in the same chat. */
export function liveChatIn(app: App, workspace: string, session: string): boolean {
  const { tree, snapshot } = app.draft;
  const live = tree?.chats.filter((row) => row.selection?.workspace === workspace);
  if (!live?.length) return false;
  if (live.some((row) => row.selection?.chat === session || row.id === `chat:${session}`)) return true;

  const parents = new Map(snapshot?.sessions
    .filter((s) => (s.workspace ?? s.cwd) === workspace)
    .map((s) => [s.id, s.continuation_of]));
  if (!parents.has(session)) return false;

  for (const row of live) {
    let id = row.selection?.chat;
    while (id && parents.has(id)) {
      const parent = parents.get(id);
      if (parent === session) return true;
      parents.delete(id); // Visit each link once, including cycles.
      id = parent;
    }
  }
  return false;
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
