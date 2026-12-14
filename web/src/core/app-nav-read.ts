import { ApiError } from "./api";
import type { App } from "./app";
import { shareTree, type Tab, type TabsView, type TreeView } from "./nav";

export type NavRead = { workspace: string; writeSeq: number; navSeq: number; advanced?: string };

const READ_TIMEOUT_MS = 5_000;

/** A stalled strip is optional. A stalled catalog must release the queue for the next push. */
async function readPass(app: App) {
  const { treeName, workspace } = app.draft;
  const controller = new AbortController();
  const { signal } = controller;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Error("Chat list refresh timed out")), READ_TIMEOUT_MS);
  });
  try {
    const required = Promise.all([
      app.api.snapshot(signal),
      app.api.tree("workspaces", signal),
      treeName === "archived" ? app.api.tree("archived", signal) : null,
    ]);
    const strip = workspace ? app.api.tabs(workspace, signal) : null;
    return await Promise.all([
      Promise.race([required, timeout]),
      Promise.race([strip, timeout]).catch(() => null),
    ]);
  } finally {
    clearTimeout(timer);
    controller.abort();
  }
}

/** Publish nothing until both the session list and navigation reads have succeeded. */
export async function readSnapshot(app: App, reconcileStrip: boolean) {
  const { treeName, workspace } = app.draft;
  const { writeSeq, navSeq } = app;
  try {
    const [[snap, tree, archivedTree], tabs] = await readPass(app);

    let read: NavRead | null = null;
    if (treeName === app.draft.treeName) {
      const stable = acceptChoices(app, tree, writeSeq);
      app.draft.tree = shareTree(app.draft.tree, tree);
      if (archivedTree) app.archivedTree = shareTree(app.archivedTree, archivedTree);
      app.sidebar.rebuildRows();

      if (tabs && workspace && workspace === app.draft.workspace) {
        read = publishStrip(app, { workspace, writeSeq, navSeq }, tabs, stable, reconcileStrip && !tree.choicesError);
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

function publishStrip(app: App, read: NavRead, tabs: TabsView, stable: boolean, reconcile: boolean) {
  if (tabs.view.workspace !== read.workspace) return null;
  // The choice event can arrive before its POST completes. Don't lose the only new strip.
  if (app.writing) {
    app.navigation.refreshAfterWrites = true;
    return null;
  }
  const strip = currentStrip(app, tabs);
  if (!strip) {
    if (stable && reconcile) app.snapshotAgain = true;
    return null;
  }
  const current = openTab(app.draft);
  app.draft.tabs = strip;
  if (!stable) return null;
  const advanced = current?.session === app.draft.openId && strip.tabs.find((t) => t.id === current.id);
  return { ...read, advanced: advanced ? advanced.session : undefined };
}

function currentSelection(app: App, read: NavRead) {
  const { draft } = app;
  return draft.surface !== "flow" && draft.tree?.view === "workspaces" && read.workspace === draft.workspace
    && !app.writing && read.writeSeq === app.writeSeq && read.navSeq === app.navSeq;
}

/** Follow a live handoff, but keep a link opened after its tab had already advanced. */
export function syncedSelection(app: App, read: NavRead | null, left: string | null) {
  const { draft } = app;
  const { tabs, workspace } = draft;
  if (!read || !currentSelection(app, read) || !tabs || tabs.workspace !== workspace) return;
  const selected = tabs.selectedChat;
  if (!selected || selected === draft.openId || selected === left) return;
  if (openTab(draft) && read.advanced !== selected) return;
  return tabs.tabs.some((tab) => tab.session === selected) ? selected : undefined;
}

/** The catalog names the latest session. A link can name an earlier one in the same chat. */
export function liveChatKey(state: App["state"], workspace: string, session: string): string | null {
  const { tree, snapshot } = state;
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
export function openTab(state: App["state"], strip = state.tabs) {
  const id = state.openId;
  if (!id || !strip || strip.workspace !== state.workspace) return;
  const direct = strip.tabs.find((tab) => tab.session === id);
  if (direct) return direct;
  const key = liveChatKey(state, strip.workspace, id);
  return strip.tabs.find((tab) => `chat:${tab.id}` === key);
}

/** A shortcut follows the open chat; a queued × retains the tab it named. */
export function closeTarget(app: App, explicit?: { workspace: string; tab: Tab }) {
  const { tabs, openId } = app.draft;
  const workspace = explicit?.workspace ?? app.draft.workspace;
  if (!workspace) return;
  if (!tabs || tabs.workspace !== workspace) return explicit && { ...explicit, session: null };

  const active = openTab(app.draft, tabs);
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
      new Promise<null>((resolve) => { timer = setTimeout(() => resolve(null), READ_TIMEOUT_MS); }),
    ]);
  } catch {
    return null;
  } finally {
    clearTimeout(timer);
  }
}
