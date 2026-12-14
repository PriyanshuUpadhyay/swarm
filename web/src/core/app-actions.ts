import { sleep } from "./api";
import { type Command } from "./commands";
import { whenPainted } from "./perf";
import { isChair, paneStatus } from "./panes";
import { chatRows, nextBlocked, paletteSources, workspaceOf, workspaceRow, type PaletteItem } from "./nav";
import { PROMPT_JUMP, firstLine } from "./app-types";
import { scopedRowId } from "./transcript";
import type { App } from "./app";

/** A new chat waits up to LIST_POLLS * LIST_POLL_MS (5 s) for the server's tree to list it. */
const LIST_POLLS = 20;
const LIST_POLL_MS = 250;

export class AppActions {
  constructor(private readonly app: App) {}

  /** ⌘T: a chat in `workspace` itself at once, with no prompt and no new worktree, also on a
   *  hub's main (ADR 0149). It opens when its `chat-start` frames end, if its start is still on screen. */
  async startChat(workspace = this.app.draft.workspace) {
    const reason = this.newChatReason(workspace);
    if (reason || !workspace) return this.app.notice(reason ?? "Pick a workspace to start a chat.");
    await this.app.newChat.start(workspace, "", { kind: "here" }, { run: null });
  }

  private newChatReason(workspace = this.app.draft.workspace): string | null {
    if (!workspace) return "Pick a workspace to start a chat.";
    const row = workspaceRow(this.app.draft.tree, workspace);
    return row && !row.newChatEnabled ? row.archived ? "This workspace is archived." : "This workspace is read-only." : null;
  }

  /** The server's tree lists a new chat after its agent poll sees the chair's pane, about a second
   *  later, and opening the chat writes a tab that the server checks against that tree. With
   *  a guard, the chat opens only if the owner still wants it after the listing check. */
  async openNew(session: string, shouldOpen = () => true, opts: { startWorkspace?: string; hasQueue?: () => boolean } = {}) {
    // The listing and any pending push share one budget. Other consumers own the reads too.
    let timer: ReturnType<typeof setTimeout> | undefined;
    const expired = new Promise<false>((resolve) => {
      timer = setTimeout(() => resolve(false), LIST_POLLS * LIST_POLL_MS);
    });
    try {
      const listed = await this.waitForListing(session, () => shouldOpen() || !!opts.hasQueue?.(), expired);
      const valid = listed && this.ready(session);
      const pending = this.app.snapshotBusy;
      if (shouldOpen()) {
        // Render now, but let a previously announced push cover the first write.
        const start = !valid ? "local" : pending ? "defer" : undefined;
        this.app.navigation.openChat(session, undefined, { start, startWorkspace: opts.startWorkspace });
      }
      if (!valid || !pending) return valid;
      if (!opts.hasQueue?.() || await Promise.race([pending, expired]) === false) return false;
      // The deferred tab write may have advanced the choice revision. It does not gate input.
      return !this.app.draft.error && this.app.listsChat(session);
    } finally {
      clearTimeout(timer);
    }
  }

  private ready(session: string) {
    return !this.app.draft.error && !this.app.writing && this.app.listsChat(session)
      && this.app.revision === this.app.draft.tree?.revision && !this.app.composing.chair(session).unreachable;
  }

  private async waitForListing(session: string, keepWaiting: () => boolean, expired: Promise<false>) {
    if (!this.app.snapshotBusy && this.ready(session)) return true;
    for (let i = 0; i < LIST_POLLS; i++) {
      if (i && this.ready(session)) return true;
      if (await Promise.race([this.app.navigation.readListing(), expired]) === false) return false;
      if (this.ready(session)) return true;
      if (this.app.draft.error || !keepWaiting()) return false;
      if (await Promise.race([sleep(LIST_POLL_MS), expired]) === false) return false;
    }
    return false;
  }

  /** Branch from a user row of the open chat or its source session. */
  branchFrom(row: string) {
    if (!this.app.draft.openId) return;
    const source = this.app.reading.open?.rows.find((r) => r.id === row)?.source_session;
    const scoped = source ? scopedRowId(row) : null;
    void this.branch(source ?? this.app.draft.openId, scoped?.local ?? row);
  }

  /** Branch from here: a new chat with the conversation before user row `row` of chat `session`,
   *  and that message in its draft. */
  branch(session: string, row: string) {
    this.setBranchPicker(false);
    return this.app.life.ask({
      title: "Branch from this message?",
      body: "A new chat starts with the conversation before this message, and the message goes in its text box. Branches the conversation, not the files.",
      action: "Branch",
      run: async () => {
        const branched = await this.app.api.post<{ session: string; text: string }>("/api/chat/branch", { session, row });
        this.app.composing.setDraft(branched.session, branched.text);
        await this.openNew(branched.session);
      },
    });
  }

  setBranchPicker(open: boolean) {
    if (this.app.draft.branchPicking === open) return;
    this.app.draft.branchPicking = open;
    this.app.notify();
  }

  /** ⌃⌘W opens the next chat whose chair or child waits for the owner. */
  openBlocked(e?: KeyboardEvent) {
    // Listed chats in sidebar order, then the chats that a collapsed workspace or "… more" hides.
    // Chats of an archived workspace are skipped, as the Dock badge does. The Workspaces view
    // leaves an archived workspace out; the Archived view and a tree not loaded yet mark nothing.
    const listed = chatRows(this.app.draft.tree).flatMap((r) => (r.selection?.chat ? [r.selection.chat] : []));
    const archived = (s: string) => {
      const row = workspaceRow(this.app.draft.tree, workspaceOf(this.app.draft.tree, this.app.draft.snapshot, s));
      return row ? row.archived : this.app.draft.tree?.view === "workspaces" && !listed.includes(s);
    };
    const visible = this.app.draft.rows.flatMap((row) => row.kind === "chat" && row.row.selection?.chat ? [row.row.selection.chat] : []);
    const order = [...new Set([...visible, ...listed, ...this.app.chatIds()])].filter((s) => !archived(s));
    const blocked = (s: string) => (this.app.draft.snapshot?.agents[s] ?? []).some((a) => paneStatus(a) === "blocked");
    const next = nextBlocked(order, blocked, this.app.draft.openId);
    if (next) this.app.navigation.openChat(next, e);
    else this.app.notice("No chat is waiting.");
  }

  // ---- palette and names ----

  setPalette(open: boolean) {
    if (this.app.draft.paletteOpen === open) return;
    this.app.draft.paletteOpen = open;
    this.app.notify();
  }

  renameChat(session: string) {
    const workspace = workspaceOf(this.app.draft.tree, this.app.draft.snapshot, session);
    if (!workspace) return;
    this.app.life.openDialog({ kind: "rename", title: "Rename chat", value: this.app.navigation.chatTitle(session), save: (name) => void this.app.navigation.choose({ op: "rename_chat", workspace, chat: session, name }) });
  }

  renameWorkspace(path: string) {
    const row = workspaceRow(this.app.draft.tree, path);
    this.app.life.openDialog({ kind: "rename", title: "Rename workspace", value: row?.title ?? "", save: (name) => void this.app.navigation.choose({ op: "rename_workspace", workspace: path, name }) });
  }

  renameProject(path: string, title: string) {
    this.app.life.openDialog({ kind: "rename", title: "Rename project", value: title, save: (name) => void this.app.navigation.choose({ op: "rename_project", project: path, name }) });
  }

  /** The palette's item order: actions, chat actions, workspaces, chats, agents
   *  (PaletteItems.build). Pure in the view, so the palette can memoize it on the view. */
  paletteItems(): PaletteItem[] {
    const items: PaletteItem[] = this.app.registry
      .list()
      .filter((c) => c.palette !== false)
      .map((c) => ({ id: `action:${c.id}`, title: c.title, group: "action", shortcut: c.chord, disabledReason: c.phase ? `Comes in ${c.phase}` : c.disabledReason?.() ?? (c.when && !c.when() ? "Unavailable in this view" : null), run: () => { this.app.registry.run(c.id); } }));

    const open = this.app.shownChat();
    const chatAction = (id: string, title: string, run: (() => void) | string): PaletteItem => ({
      id: `chatAction:${id}`,
      title,
      group: "action",
      disabledReason: typeof run === "string" ? `Comes in ${run}` : null,
      run: typeof run === "string" ? () => {} : run,
    });

    if (open)
      items.push(
        chatAction("closeTab", "Close Tab", () => void this.app.navigation.closeTab()),
        chatAction("endChat", "End chat", () => void this.app.life.endChat(open, false)),
        { ...chatAction("archiveChat", "Archive chat", () => void this.app.life.endChat(open, true)), shortcut: "Shift+Meta+W" },
        chatAction("renameChat", "Rename chat", () => this.renameChat(open)),
      );
    items.push(chatAction("reopenChat", "Archived chats", () => this.app.life.openClosed()));
    if (open) items.push(chatAction("switchModel", "Switch model", () => this.app.life.openSwitchModel(open)));

    const sources = paletteSources(this.app.draft.tree, this.app.draft.snapshot);
    const chats: PaletteItem[] = [];
    const agents: PaletteItem[] = [];
    for (const w of sources) {
      const title = w.project && w.project !== w.facts.title ? `${w.project} / ${w.facts.title}` : w.facts.title;
      items.push({ id: `workspace:${w.path}`, title, subtitle: w.facts.branch ?? undefined, group: "workspace", status: w.status, recency: w.at, run: () => void this.app.navigation.selectWorkspace(w.path) });
      for (const { row: c, info, at } of w.chats) {
        const session = c.selection?.chat!;
        chats.push({ id: `chat:${session}`, title: c.title, subtitle: title, group: "chat", status: c.status, recency: at, run: () => this.app.navigation.openChat(session) });

        for (const a of this.app.draft.snapshot?.agents[session] ?? [])
          if (info && a.alive && !isChair(a, info))
            agents.push({
              id: `agent:${session}:${a.id}`,
              title: a.id,
              subtitle: `${a.role} · ${c.title}`,
              group: "agent",
              status: paneStatus(a),

              run: () => {
                this.app.navigation.openChat(session);
                this.app.panes.focusPane(a.id);
              },
            });
      }
    }

    // Shown only for a query, as the empty palette lists Recent and Actions.
    const prompts: PaletteItem[] = open
      ? this.app.composing.history(open).map((text, i) => ({
          id: `prompt:${i}`,
          title: firstLine(text, 120),
          group: "prompt",
          run: () => {
            this.app.composing.reuse(open, text);
            // The closing dialog gives the focus back to where it was, so focus after it is gone.
            whenPainted(() => !document.querySelector('[role="dialog"]'), () => document.querySelector<HTMLElement>('[data-testid="composer"]')?.focus());
          },
        }))
      : [];

    return [...items, ...chats, ...agents, ...prompts];
  }

  // ---- commands ----

  /** Commands in the order of the action list. */
  commands(): Command[] {
    const inTree = () => {
      const a = document.activeElement;
      return !!a && !a.closest("a, button, input, textarea, select, [contenteditable=true]") && a.closest('[data-testid="sidebar"]') !== null;
    };

    const tree = (id: string, title: string, chord: string, run: (e?: KeyboardEvent) => void): Command => ({
      id,
      title,
      chord,
      palette: false,
      when: () => !this.app.draft.paletteOpen && inTree(),
      run,
    });

    const chat = () => this.app.shownChat() !== null;
    const cmds: Command[] = [
      { id: "chat.compose", title: "New Chat…", chord: "Meta+N", run: () => this.app.newChat.open() },
      {
        id: "chat.new",
        title: "New Chat Here",
        chord: "Meta+T",
        disabledReason: () => this.newChatReason(),
        // A held key must not start one chat per repeat.
        run: (e) => void (e?.repeat || this.startChat()),
      },
      { id: "project.new", title: "New Project…", chord: "Shift+Meta+N", run: () => this.app.life.openProject("create") },

      { id: "workspace.next", title: "Next Workspace", chord: "Ctrl+Meta+ArrowDown", run: (e) => this.app.navigation.stepWorkspace(1, e) },
      { id: "workspace.prev", title: "Previous Workspace", chord: "Ctrl+Meta+ArrowUp", run: (e) => this.app.navigation.stepWorkspace(-1, e) },
      { id: "chat.next", title: "Next Chat", chord: "Shift+Meta+]", run: (e) => this.app.navigation.stepChat(1, e) },
      { id: "chat.prev", title: "Previous Chat", chord: "Shift+Meta+[", run: (e) => this.app.navigation.stepChat(-1, e) },
      { id: "run.pick", title: "Pick a Model", chord: "Shift+Meta+M", palette: false, when: chat, run: (e) => { if (!e?.repeat) this.app.life.openSwitchModel(this.app.draft.openId!); } },
      // nextFavorite ignores failed catalog reads; pickRun owns any switch failure.
      { id: "run.favorite", title: "Next Favourite Model", chord: "Ctrl+Meta+M", when: chat, run: (e) => { if (!e?.repeat) void this.app.life.nextFavorite(this.app.draft.openId!); } },

      { id: "pane.zoom", title: "Zoom Pane", chord: "Shift+Meta+Enter", when: chat, run: () => this.app.panes.toggleZoom() },
      {
        id: "composer.focus",
        title: "Focus Composer",
        chord: "Meta+L",
        when: () => this.app.draft.surface === "chats",
        run: () => {
          this.app.panes.revealChat();
          document.querySelector<HTMLElement>('[data-testid="composer"]')?.focus();
        },
      },
    ];

    cmds.push(
      { id: "find.open", title: "Find", chord: "Meta+F", when: chat, run: () => this.app.reading.openFind() },
      { id: "chat.annotate", title: "Annotate Chat", chord: "Shift+Meta+A", when: chat, run: () => this.app.notes.toggleMode() },
      { id: "prompt.prev", title: "Previous Prompt", chord: "Ctrl+Alt+ArrowUp", when: chat, run: () => void window.dispatchEvent(new CustomEvent(PROMPT_JUMP, { detail: -1 })) },
      { id: "prompt.next", title: "Next Prompt", chord: "Ctrl+Alt+ArrowDown", when: chat, run: () => void window.dispatchEvent(new CustomEvent(PROMPT_JUMP, { detail: 1 })) },
      { id: "chat.blocked", title: "Next waiting chat", chord: "Ctrl+Meta+W", run: (e) => this.openBlocked(e) },

      {
        id: "chat.stop",
        title: "Stop the Chair",
        chord: "Meta+.",
        when: () => {
          const session = this.app.shownChat();
          return session !== null && !this.app.composing.chair(session).unreachable;
        },
        run: () => void this.app.composing.interrupt(this.app.draft.openId!),
      },

      { id: "palette", title: "Search", chord: "Meta+K", palette: false, run: () => this.setPalette(!this.app.draft.paletteOpen) },
      { id: "palette.alt", title: "Search", chord: "Shift+Meta+P", palette: false, run: () => this.setPalette(!this.app.draft.paletteOpen) },
      { id: "find.next", title: "Find Next", palette: false, chord: "Meta+G", when: chat, run: () => this.app.reading.stepFind(1) },
      { id: "find.prev", title: "Find Previous", palette: false, chord: "Shift+Meta+G", when: chat, run: () => this.app.reading.stepFind(-1) },
      { id: "tab.close", title: "Close Tab", palette: false, chord: "Meta+W", run: () => void this.app.navigation.closeTab() },
      // The palette lists Archive chat with this key, so the command stays out of it.
      { id: "chat.archive", title: "Archive Chat", chord: "Shift+Meta+W", palette: false, when: chat, run: (e) => void (e?.repeat || this.app.life.endChat(this.app.draft.openId!, true)) },
      { id: "recent.closed", title: "Reopen Closed Tab", chord: "Shift+Meta+T", run: () => this.app.navigation.reopenTab() },
      { id: "recent.prev", title: "Previous Recent Chat", palette: false, chord: "Ctrl+Tab", run: (e) => this.app.navigation.stepRecent(-1, e) },
      { id: "recent.next", title: "Next Recent Chat", palette: false, chord: "Ctrl+Shift+Tab", run: (e) => this.app.navigation.stepRecent(1, e) },

      tree("tree.down", "Select next row", "j", (e) => this.app.sidebar.moveSelection(1, e)),
      tree("tree.down2", "Select next row", "ArrowDown", (e) => this.app.sidebar.moveSelection(1, e)),
      tree("tree.up", "Select previous row", "k", (e) => this.app.sidebar.moveSelection(-1, e)),
      tree("tree.up2", "Select previous row", "ArrowUp", (e) => this.app.sidebar.moveSelection(-1, e)),
      tree("tree.home", "Select first row", "Home", (e) => this.app.sidebar.moveSelection("home", e)),
      tree("tree.end", "Select last row", "End", (e) => this.app.sidebar.moveSelection("end", e)),
      tree("tree.collapse", "Collapse", "ArrowLeft", (e) => this.app.sidebar.collapse(e)),
      tree("tree.expand", "Expand", "ArrowRight", (e) => this.app.sidebar.expand(e)),
      tree("tree.open", "Open", "Enter", (e) => this.app.sidebar.activate(e)),
      { ...tree("tree.unmark", "Clear selected chats", "Escape", () => this.app.sidebar.clearMarked()), when: () => !this.app.draft.paletteOpen && inTree() && this.app.draft.marked.size > 0 },
    );

    for (const d of ["left", "right", "up", "down"] as const)
      cmds.push({
        id: `pane.focus.${d}`,
        title: `Focus ${d[0].toUpperCase()}${d.slice(1)}`,
        chord: `Alt+Meta+Arrow${d[0].toUpperCase()}${d.slice(1)}`,
        palette: false,
        when: chat,
        run: () => this.app.panes.movePaneFocus(d),
      });

    for (let n = 1; n <= 9; n++)
      cmds.push({ id: `chat.${n}`, title: n === 9 ? "Last Chat" : `Chat ${n}`, chord: `Meta+${n}`, palette: false, run: (e) => this.app.navigation.pickChat(n, e) });
    return cmds;
  }
}
