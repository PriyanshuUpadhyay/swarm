

import { measure, whenPainted } from "./perf";
import { foldId, archivedSession, navRows, type NavRow, type TreeName } from "./nav";
import { message, markable } from "./app-types";
import type { App } from "./app";

export class AppSidebar {
  constructor(private readonly app: App) {}

  // ---- sidebar ----

  select(id: string, e?: KeyboardEvent) {
    this.app.draft.selected = id;
    this.app.notify();
    const sidebarFocused = document.activeElement?.closest('[data-testid="sidebar"]') != null;
    const row = () => document.querySelector<HTMLElement>(`[data-testid="tree-row"][data-id="${CSS.escape(id)}"]`);
    if (sidebarFocused) whenPainted(() => row() !== null, () => row()?.focus());
    // A later key move in the same frame supersedes this one; its paint covers this one too.
    if (e) measure("key", id, e.timeStamp, () => this.app.draft.selected !== id || row()?.getAttribute("aria-selected") === "true");
  }

  moveSelection(to: number | "home" | "end", e?: KeyboardEvent) {
    if (!this.app.draft.rows.length) return;
    const i = this.app.draft.rows.findIndex((r) => r.id === this.app.draft.selected);
    const next = to === "home" ? 0 : to === "end" ? this.app.draft.rows.length - 1 : Math.max(0, Math.min(this.app.draft.rows.length - 1, i + to));
    if (this.app.draft.rows[next].id !== this.app.draft.selected) this.select(this.app.draft.rows[next].id, e);
  }

  /** ← collapses an open row, else moves to its parent. */
  collapse(e?: KeyboardEvent) {
    const row = this.app.draft.rows.find((r) => r.id === this.app.draft.selected);
    if (!row) return;
    if (row.expanded) this.toggle(row.id);
    else if (row.parentId) this.select(row.parentId, e);
  }

  /** → opens a closed row, else moves to its first child. */
  expand(e?: KeyboardEvent) {
    const i = this.app.draft.rows.findIndex((r) => r.id === this.app.draft.selected);
    const row = this.app.draft.rows[i];
    if (!row || row.expanded === null) return;
    if (!row.expanded) this.toggle(row.id);
    else if (this.app.draft.rows[i + 1]?.parentId === row.id) this.select(this.app.draft.rows[i + 1].id, e);
  }

  /** Folds or opens a header, workspace or chat. It shows at once; the server confirms it. */
  toggle(id: string) {
    const row = this.app.draft.rows.find((r) => r.id === id);
    if (!row || row.expanded === null) return;
    this.app.navigation.stopKeyboardFollow();
    const open = !row.expanded;
    this.app.folds.set(foldId(row), open);
    this.app.draft.rows = navRows(this.app.draft.treeName === "archived" ? this.app.archivedTree : this.app.draft.tree, this.app.folds);
    this.app.notify();
    void this.app.navigation.choose({ op: open ? "expand" : "collapse", id: foldId(row) });
  }

  /** Enter: open a chat or a workspace, fold a header, or list a workspace's other chats. */
  activate(e?: KeyboardEvent) {
    const row = this.app.draft.rows.find((r) => r.id === this.app.draft.selected);
    if (row) this.runRow(row, e);
  }

  /** Unarchives an archived chat and opens it. A second press while one runs does nothing, and a
   *  failure shows as a notice. */
  unarchive(session: string) {
    if (this.app.unarchiving.has(session)) return;
    this.app.unarchiving.add(session);
    this.app.life
      .reopen(session)
      .then(() => { this.app.navigation.closedTabs = this.app.navigation.closedTabs.filter((id) => id !== session); })
      .catch((err) => this.app.notice(`Unarchive failed: ${message(err)}`, true))
      .finally(() => this.app.unarchiving.delete(session));
  }

  /** A plain click clears the picked chats. ⌘-click picks or drops one chat row, and Shift-click
   *  picks the chat rows from the selected chat to this one, or only this one when the selected row
   *  is not a chat; neither opens the chat. While chats are picked, either click on another row does
   *  nothing. */
  clickRow(id: string, pick: "toggle" | "range" | null = null) {
    const row = this.app.draft.rows.find((r) => r.id === id);
    if (!row) return;
    if (pick && !markable(row) && this.app.draft.marked.size) return;
    if (pick && markable(row)) {
      const marked = new Set(this.app.draft.marked);
      const from = this.app.draft.rows.find((r) => r.id === this.app.draft.selected);
      if (!marked.size && from && markable(from)) marked.add(from.id);
      if (pick === "toggle") {
        if (!marked.delete(id)) marked.add(id);
      } else {
        // A header anchor, as after the selected chat left the tree, would pick from the top.
        const anchor = from && markable(from) ? from : row;
        const [a, b] = [this.app.draft.rows.indexOf(anchor), this.app.draft.rows.indexOf(row)].sort((x, y) => x - y);
        for (const r of this.app.draft.rows.slice(a, b + 1)) if (markable(r)) marked.add(r.id);
      }
      this.app.draft.marked = marked;
      this.app.draft.selected = id;
      return this.app.notify();
    }
    if (this.app.draft.marked.size) this.app.draft.marked = new Set();
    this.app.draft.selected = id;
    // A click only selects an archived chat, so a stray click does not unarchive it. Enter does.
    if (row.kind === "archived-chat") return this.app.notify();
    this.runRow(row);
  }

  runRow(nav: NavRow, e?: KeyboardEvent) {
    const row = nav.row;
    if (!row) return this.toggle(nav.id);
    const sel = row.selection ?? { workspace: null, chat: null, agentSession: null, agent: null };
    // Archive folds and restores archived chats.
    if (row.kind === "archived") return this.toggle(nav.id);
    if (row.kind === "archived-chat") return this.unarchive(archivedSession(nav.id));
    // The archive view only shows; Restore is in the menu, and an archived workspace takes no selection.
    if (this.app.draft.treeName === "archived") {
      if (row.kind === "chat" && sel.chat) this.app.navigation.openChat(sel.chat, e, { write: false });
      return;
    }
    if (row.kind === "more") {
      // The choice queue reports a refused write and reloads the tree.
      void this.app.navigation.choose({ op: "expand_list", id: nav.section.collapseId, expanded: !row.expanded });
    } else if (row.kind === "workspace") void this.app.navigation.selectWorkspace(row.id, e);
    else if (row.kind === "child") {
      const session = sel.agentSession ?? sel.chat;
      if (session) this.app.navigation.openChat(session, e);
      if (sel.agent) this.app.panes.focusPane(sel.agent);
    } else if (sel.chat) this.app.navigation.openChat(sel.chat, e);
  }

  /** Pin from the menu and open a folded Pinned header to show it. */
  async pin(workspace: string) {
    if (!(await this.app.navigation.choose({ op: "pin", workspace }))) return;
    const pinned = this.app.draft.tree?.sections.find((s) => s.kind === "pinned");
    if (pinned && !pinned.expanded) void this.app.navigation.choose({ op: "expand", id: pinned.collapseId });
  }

  /** The Workspaces / Archived switch at the foot of the sidebar. */
  setTreeName(name: TreeName) {
    if (name === this.app.draft.treeName) return;
    this.app.draft.treeName = name;
    this.app.draft.rows = navRows(name === "archived" ? this.app.archivedTree : this.app.draft.tree, this.app.folds);
    this.app.notify();
    void this.app.navigation.refreshSnapshot();
  }

  /** The sessions of the picked chat rows that the tree still lists. */
  markedChats(): string[] {
    return this.app.draft.rows.filter((r) => this.app.draft.marked.has(r.id) && markable(r)).map((r) => r.row!.selection!.chat!);
  }

  clearMarked() {
    if (!this.app.draft.marked.size) return;
    this.app.draft.marked = new Set();
    this.app.notify();
  }
}
