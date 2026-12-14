import { ApiError } from "./api";
import type { App } from "./app";
import { shareTree, type Tab, type Tabs, type TabsView, type TreeView } from "./nav";

export type NavRead = { workspace: string; writeSeq: number; navSeq: number };

const CLOSE_READ_TIMEOUT_MS = 5_000;

/** Publish nothing until both the session list and navigation reads have succeeded. */
export async function readSnapshot(app: App, reconcileStrip: boolean) {
  const { treeName, workspace } = app.draft;
  const { writeSeq, navSeq } = app;
  try {
    const [snap, tree, archivedTree, tabs] = await Promise.all([
      app.api.snapshot(),
      app.api.tree("workspaces"),
      treeName === "archived" ? app.api.tree("archived") : null,
      // An unknown workspace is a 404; the strip stays empty.
      workspace ? app.api.tabs(workspace).catch(() => null) : null,
    ]);

    let read: NavRead | null = null;
    if (treeName === app.draft.treeName) {
      const stable = acceptChoices(app, tree, writeSeq);
      app.draft.tree = shareTree(app.draft.tree, tree);
      if (archivedTree) app.archivedTree = shareTree(app.archivedTree, archivedTree);
      app.sidebar.rebuildRows();

      if (stable && tabs && workspace && acceptStrip(app, workspace, tabs, reconcileStrip && !tree.choicesError)) {
        read = { workspace, writeSeq, navSeq };
      }
    }

    app.streaming.applySnapshot(snap);
    app.navigation.afterNav(read);
    app.draft.error = null;
  } catch (err) {
    app.draft.error = String(err);
    if (err instanceof ApiError && err.status === 401) app.unauthorized();
  }
  app.notify();
}

function acceptChoices(app: App, tree: TreeView, writeSeq: number) {
  if (app.writing || writeSeq !== app.writeSeq) return false;
  // A cached read can confirm the current revision, never restore a rejected one.
  if (!tree.choicesError) app.revision = tree.revision;
  else if (tree.revision !== app.revision) app.revision = null;
  app.folds.clear();
  return true;
}

function acceptStrip(app: App, workspace: string, tabs: TabsView, reconcile: boolean) {
  if (workspace !== app.draft.workspace || tabs.view.workspace !== workspace) return false;
  const strip = currentStrip(app, tabs);
  if (strip) app.draft.tabs = strip;
  // Separate reads can straddle a write. Reconcile at most once per refresh.
  else if (reconcile) app.snapshotAgain = true;
  return !!strip;
}

/** The catalog names the latest session. A link can name an earlier one in the same chat. */
export function liveChatKey(app: App, workspace: string, session: string): string | null {
  const { tree, snapshot } = app.draft;
  const live = tree?.chats.filter((row) => row.selection?.workspace === workspace);
  if (!live?.length) return null;
  const direct = live.find((row) => row.selection?.chat === session || row.id === `chat:${session}`);
  if (direct) return direct.id;

  const parents = new Map(snapshot?.sessions
    .filter((s) => (s.workspace ?? s.cwd) === workspace)
    .map((s) => [s.id, s.continuation_of]));
  // An archived continuation can be restored alongside a newer sibling.
  const ancestors = new Set<string>();
  let ancestor: string | null | undefined = session;
  while (ancestor && parents.has(ancestor) && !ancestors.has(ancestor)) {
    ancestors.add(ancestor);
    ancestor = parents.get(ancestor);
  }

  for (const row of live) {
    let id = row.selection?.chat;
    while (id && parents.has(id)) {
      const parent = parents.get(id);
      if (parent && ancestors.has(parent)) return row.id;
      parents.delete(id); // Visit each link once, including cycles.
      id = parent;
    }
  }
  return null;
}

/** A tab keeps the oldest chat key even when its session advances to a sibling. */
export function openTab(app: App, strip: Tabs) {
  const id = app.draft.openId;
  if (!id || strip.workspace !== app.draft.workspace) return;
  const direct = strip.tabs.find((tab) => tab.session === id);
  if (direct) return direct;
  const key = liveChatKey(app, strip.workspace, id);
  return strip.tabs.find((tab) => `chat:${tab.id}` === key);
}

/** A shortcut follows the open chat; a queued × retains the tab it named. */
export function closeTarget(app: App, explicit?: { workspace: string; tab: Tab }) {
  const { tabs, openId } = app.draft;
  const workspace = explicit?.workspace ?? app.draft.workspace;
  if (!workspace) return;
  if (!tabs || tabs.workspace !== workspace) return explicit && { ...explicit, session: null };

  const active = openTab(app, tabs);
  const tab = explicit ? tabs.tabs.find((t) => t.id === explicit.tab.id) : active;
  if (!tab || tab.pending || !tab.canHide) return;
  return { workspace, tab, session: active === tab ? openId : null };
}

/** A confirmed close must take effect before the next queued close, even if the strip read fails. */
export function pruneTab(app: App, workspace: string, id: string) {
  const strip = app.draft.tabs;
  if (strip?.workspace !== workspace) return;
  app.draft.tabs = { ...strip, tabs: strip.tabs.filter((tab) => tab.id !== id) };
  app.notify();
}

/** A push can advance the revision while a tab read is in flight, even without a conflict. */
export function currentStrip(app: App, reply: TabsView | null) {
  return reply && reply.revision === app.revision ? reply.view : null;
}

export async function readCloseStrip(app: App, workspace: string): Promise<TabsView | null> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([
      app.api.tabs(workspace),
      // A stalled strip read must release the close queue.
      new Promise<null>((resolve) => { timer = setTimeout(() => resolve(null), CLOSE_READ_TIMEOUT_MS); }),
    ]);
  } catch {
    return null;
  } finally {
    clearTimeout(timer);
  }
}
