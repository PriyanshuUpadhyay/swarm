// The sidebar, tab strip and palette on the Rust view model (P2a, ADR 0049 and 0054). Rust owns the
// tree, its order, names, folds and fields; this module only lays the wire out for rendering and keys.

import type { Carry, SendKey } from "./composer";
import type { Session, Snapshot } from "./api";
import { fuzzySearchItems } from "./fuzzy-search";

export type Status = "ended" | "done" | "working" | "error" | "blocked";

/** Translate stored and wire states only at the display boundary. */
export const shownStatus = (status: Status | "idle") => status === "blocked" ? "waiting" : status === "error" ? "failed" : status;
export type Field = { field: string; text: string; status?: Status };
export type Selection = { workspace: string | null; chat: string | null; agentSession: string | null; agent: string | null };

export type SidebarRow = {
  id: string;
  kind: "workspace" | "chat" | "child" | "more" | "archived" | "archived-chat";
  depth: number;
  parentId: string | null;
  expanded: boolean;
  hasChildren: boolean;
  childrenSummary: string | null;
  title: string;
  detail: string;
  status: Status | null;
  counts: { status: Status; count: number }[];
  age: string | null;
  help: string;
  pinned: boolean;
  archived: boolean;
  missing: boolean;
  newChatEnabled: boolean;
  // A hub's main: the composer starts a project's new chat here, in its own worktree (ADR 0146).
  startsChatWorktree: boolean;
  dimmed: boolean;
  needsYou?: boolean;
  standsForWorkspace?: boolean;
  groupedWorkspaces?: string[];
  fields: Field[];
  // Null on a "more" or archived row (Option<Selection> in src/view/sidebar.rs).
  selection: Selection | null;
};

export type Section = {
  id: string;
  kind: "pinned" | "project" | "more-projects";
  path: string | null;
  /** A plain folder project: it has no header, and its one workspace row stands for it. */
  folder: boolean;
  collapseId: string;
  expanded: boolean;
  title: string;
  status: Status | null;
  fields: Field[];
  rows: SidebarRow[];
  parentId?: string;
  count?: number;
};

export type PrFact = { number: number; url: string; state: "open" | "draft" | "merged"; ci: "passed" | "failed" | "pending" | "unknown" };
export type PrChoice = PrFact & { title: string; updatedAt: string };
export type LineTotals = { addedLines: number; removedLines: number };
export type ProjectFacts = { path: string; title: string; folder: boolean };
export type WorkspaceFacts = {
  projectPath: string;
  title: string;
  missing: boolean;
  archived: boolean;
  pinned: boolean;
  newChatEnabled: boolean;
  startsChatWorktree: boolean;
  branch: string | null;
  diff: LineTotals | null;
  pr: PrFact | null;
  prChoices?: PrChoice[] | null;
};

export type TreeName = "workspaces" | "archived";

export type TreeView = {
  version: number;
  revision: string;
  view: TreeName;
  sections: Section[];
  /** All live chats, independent of sidebar folds and list limits. */
  chats: SidebarRow[];
  projects: ProjectFacts[];
  workspaces: Record<string, WorkspaceFacts>;
  selectedRow: string | null;
  archivedStatus: Status | null;
  choicesError: string | null;
  /** The owner's `prefs` in choices.json, Swift keys; an absent notice switch is on. */
  prefs: Prefs;
  /** Whether tmux is on the server's PATH, so Settings can offer it as the terminal host (ADR 0131). */
  tmuxAvailable?: boolean;
};

export type ModelChoice = { provider: string; model: string };

export const THEME = ["system", "light", "dark"] as const;
export type Theme = (typeof THEME)[number];
export const FONT_SANS = ["swarm", "system", "helvetica", "avenir"] as const;
export const FONT_MONO = ["swarm", "system", "menlo", "monaco"] as const;
export type FontSansPreset = (typeof FONT_SANS)[number];
export type FontMonoPreset = (typeof FONT_MONO)[number];
/** Either a preset key (`FONT_SANS` / `FONT_MONO`) or an installed system font family name. */
export type FontSans = string;
export type FontMono = string;

const BAD_FONT_CHARS = /[\p{Cc}"'\\;{}<>]/u;

export function validFontChoice(value: unknown): value is string {
  return typeof value === "string" && value.length > 0 && value.length <= 128 && value.trim() === value && !BAD_FONT_CHARS.test(value);
}

export const TOOL_EXPAND_MODES = ["collapsed", "preview", "expanded"] as const;
export type ToolExpandMode = (typeof TOOL_EXPAND_MODES)[number];
export type ChatExpand = {
  thinking: boolean;
  toolGroups: boolean;
  commands: ToolExpandMode;
  edits: ToolExpandMode;
  otherTools: ToolExpandMode;
};
export type ChatExpandPrefs = Partial<ChatExpand>;

const isToolExpandMode = (value: unknown): value is ToolExpandMode =>
  value === "collapsed" || value === "preview" || value === "expanded";

/** Resolves per-element chat defaults from `prefs.chatExpand`, falling back to legacy `prefs.chatDetail`
 *  so existing Full users keep thinking, tool groups, and tool previews on until changed (ADR 0047). */
export function resolveChatExpand(prefs?: Prefs): ChatExpand {
  const full = prefs?.chatDetail === "full";
  const saved = prefs?.chatExpand;
  const fallbackTool: ToolExpandMode = full ? "preview" : "collapsed";
  return {
    thinking: typeof saved?.thinking === "boolean" ? saved.thinking : full,
    toolGroups: typeof saved?.toolGroups === "boolean" ? saved.toolGroups : full,
    commands: isToolExpandMode(saved?.commands) ? saved.commands : fallbackTool,
    edits: isToolExpandMode(saved?.edits) ? saved.edits : fallbackTool,
    otherTools: isToolExpandMode(saved?.otherTools) ? saved.otherTools : fallbackTool,
  };
}

export const chatExpandKey = (e: ChatExpand): string =>
  `${e.thinking ? 1 : 0}${e.toolGroups ? 1 : 0}:${e.commands}:${e.edits}:${e.otherTools}`;

export type Prefs = {
  theme?: Theme;
  /** The key that sends a prompt: `commandReturn` (absent) or `return`. */
  sendKey?: SendKey;
  /** What a switch to another CLI brings; absent means File (ADR 0168). */
  switchCarry?: Carry;
  favoriteModels?: ModelChoice[];
  recentModels?: ModelChoice[];
  newChatModel?: ModelChoice;
  /** Where a new chat runs: `pty` (absent) or `tmux`, which counts only while tmux is on PATH (ADR 0131). */
  terminalHost?: "pty" | "tmux";
  fontSans?: FontSans;
  fontMono?: FontMono;
  /** Legacy preset (`compact` or `full`); unset fields in `chatExpand` inherit from it (ADR 0047). */
  chatDetail?: "compact" | "full";
  /** Per-element default expand state in chats (ADR 0047). */
  chatExpand?: ChatExpandPrefs;
  usageHUDAsked?: boolean;
  notices?: { post?: boolean; sound?: boolean; done?: boolean; badge?: boolean; mutedProjects?: string[] };
};

export type Tab = {
  /** The stable chat key; a continued chat keeps it. */
  id: string;
  /** The chat's current session. */
  session: string;
  title: string;
  status: Status | null;
  badge: string | null;
  canClose: boolean;
  canHide: boolean;
  pending: "starting" | "failed" | "closing" | null;
  fields: Field[];
  children: { count: number; blocked: number; firstBlocked: string | null; text: string } | null;
};

/** A workspace's tabs in the owner's order. */
export type Tabs = {
  workspace: string;
  tabs: Tab[];
  history: string[];
  selectedChat: string | null;
  previousRecent: string | null;
  nextRecent: string | null;
  stepTargets: Record<string, [string | null, string | null]>;
};

export type TabsView = { version: number; revision: string; view: Tabs };

/** One `POST /api/choices` operation (P2a). The app adds the revision. */
export type ChoiceOp =
  | { op: "pin" | "unpin"; workspace: string }
  | { op: "collapse" | "expand"; id: string }
  | { op: "expand_list"; id: string; expanded?: boolean }
  | { op: "rename_workspace"; workspace: string; name: string }
  | { op: "rename_chat"; workspace: string; chat: string; name: string }
  | { op: "rename_project"; project: string; name: string }
  | { op: "open_tab"; workspace: string; chat: string }
  | { op: "close_tab" | "import_chat"; workspace: string; chat: string }
  | { op: "move_tab" | "step_tab"; workspace: string; chat: string; target: string }
  | { op: "selected_chat"; workspace: string; chat: string | null; recording_history?: boolean }
  | { op: "seen"; workspace: string; chat: string }
  | { op: "setup_script"; project: string; setup_script: string }
  | { op: "pref"; key: string; value: string | boolean | ModelChoice | ModelChoice[] | null }
  | { op: "mute_project"; project: string; muted: boolean };

/** The new tree, with each row and section that did not change kept as the old object, so a
 *  memoized row skips its render on a refresh. */
export function shareTree(old: TreeView | null, next: TreeView): TreeView {
  if (!old) return next;
  const rows = new Map<string, SidebarRow>();
  const sections = new Map(old.sections.map((s) => [s.id, s]));
  for (const s of old.sections) for (const r of s.rows) rows.set(`${s.id}\n${r.id}`, r);
  const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);
  return {
    ...next,
    sections: next.sections.map((s) => {
      const kept = s.rows.map((r) => {
        const o = rows.get(`${s.id}\n${r.id}`);
        return o && same(o, r) ? o : r;
      });
      const o = sections.get(s.id);
      const section = { ...s, rows: kept };
      return o && o.rows.length === kept.length && o.rows.every((r, i) => r === kept[i]) && same({ ...o, rows: 0 }, { ...s, rows: 0 }) ? o : section;
    }),
  };
}

/** One sidebar line: a section header, or a tree row under it. */
export type NavRow = {
  id: string;
  /** aria-level: 1 for a header, 2 for a workspace, and so on. */
  level: number;
  /** True or false for a row that folds; null for one that does not. */
  expanded: boolean | null;
  parentId: string | null;
  section: Section;
} & ({ kind: Section["kind"]; row: null } | { kind: SidebarRow["kind"]; row: SidebarRow });

/** The lines in render order. The archived view has no folds. `folds` holds the owner's fold
 *  presses that the server has not confirmed yet, so a fold shows at once. */
export function navRows(tree: TreeView | null, folds: ReadonlyMap<string, boolean> = new Map()): NavRow[] {
  if (!tree) return [];
  const archive = tree.view === "archived";
  const out: NavRow[] = [];
  for (const section of tree.sections) {
    if (section.parentId && folds.get(section.parentId) === false) continue;
    const expanded = archive || section.folder || (folds.get(section.collapseId) ?? section.expanded);
    const level = section.parentId ? 2 : 1;
    if (!section.folder) out.push({ id: section.id, kind: section.kind, level, expanded: archive ? null : expanded, parentId: section.parentId ?? null, section, row: null });
    if (!expanded) continue;
    // Rows under a folded row are skipped until the depth comes back up.
    let hideBelow = Infinity;
    for (const row of section.rows) {
      if (row.depth > hideBelow) continue;
      hideBelow = Infinity;
      const open = row.hasChildren ? (folds.get(row.id) ?? row.expanded) : null;
      if (open === false) hideBelow = row.depth;
      // A folder has no header, so its rows move up one level.
      const parentId = row.parentId ?? (section.folder ? section.parentId ?? null : section.id);
      out.push({ id: row.id, kind: row.kind, level: row.depth + level + (section.folder ? 0 : 1), expanded: open, parentId, section, row });
    }
  }
  return out;
}

export function workspaceSection(sections: readonly Section[], workspace: string, project: string | undefined): Section | undefined {
  return sections.find((s) => s.path === project || s.rows.some((r) => r.groupedWorkspaces?.includes(workspace))) ??
    sections.find((s) => s.rows.some((r) => r.selection?.workspace === workspace));
}

/** The visible chat row, else its workspace row or the header of its folded section. */
export function currentRow(rows: NavRow[], openId: string | null, workspace: string | null, tree?: TreeView | null): string | null {
  const chat = openId ? rows.find((r) => r.kind === "chat" && r.row.selection?.chat === openId) : undefined;
  if (chat) return chat.id;
  if (!workspace) return null;
  const owner = rows.find((r) => r.kind === "workspace" && (r.id === workspace || r.row.groupedWorkspaces?.includes(workspace)));
  if (owner) return owner.id;
  const project = workspaceRow(tree ?? null, workspace)?.projectPath;
  const header = workspaceSection(rows.flatMap((r) => r.row ? [] : [r.section]), workspace, project);
  return header?.id ?? (project && rows.some((r) => r.kind === "more-projects") ? "more-projects" : null);
}

/** The session of an `archived-chat:<session>` row. */
export const archivedSession = (id: string) => id.slice("archived-chat:".length);

/** The id a fold op takes: a header's collapse id, else the row id. */
export const foldId = (r: NavRow) => (r.row ? r.id : r.section.collapseId);

/** Every tree row with a chat, across both sections. */
export function chatRows(tree: TreeView | null): SidebarRow[] {
  return tree?.chats ?? [];
}

/** The workspace a session belongs to: from the tree, else from the snapshot. */
export function workspaceOf(tree: TreeView | null, snapshot: Snapshot | null, session: string): string | null {
  const workspace = chatRows(tree).find((r) => r.selection?.chat === session)?.selection?.workspace;
  if (workspace) return workspace;
  const row = snapshot?.sessions.find((s) => s.id === session);
  return row ? (row.workspace ?? row.cwd) : null;
}

/** The canonical workspace facts, even when the sidebar has no workspace row. */
export function workspaceRow(tree: TreeView | null, path: string | null): WorkspaceFacts | undefined {
  return path && tree && Object.hasOwn(tree.workspaces, path) ? tree.workspaces[path] : undefined;
}

function sessionsById(snapshot: Snapshot | null) {
  return new Map(snapshot?.sessions.map((s) => [s.id, s]));
}

/** Last activity in seconds, including agent state changes. */
function recency(snapshot: Snapshot | null, s: Session | undefined): number | null {
  if (!s) return null;
  let at = s.created_at > 1e12 ? s.created_at / 1000 : s.created_at;
  if (typeof s.last_message_at === "number") at = Math.max(at, s.last_message_at);
  for (const a of snapshot?.agents[s.id] ?? []) if (typeof a.state_at_s === "number") at = Math.max(at, a.state_at_s);
  return at;
}

export type RecentChat = {
  session: string;
  title: string;
  project: string;
  workspace: string;
  workspacePath: string;
  age: string | null;
  status: Status | null;
  unread: boolean;
};

function titlesByPath(tree: TreeView | null) {
  return new Map(tree?.projects.map((p) => [p.path, p.title]));
}

export function projectTitle(tree: TreeView | null, path: string | undefined): string | undefined {
  return tree?.projects.find((project) => project.path === path)?.title;
}

/** The listed chats across all projects, newest activity first, at most `limit` (HomeModel.recentWork). */
export function recentWork(tree: TreeView | null, snapshot: Snapshot | null, limit = 8): RecentChat[] {
  const sessions = sessionsById(snapshot);
  const titles = titlesByPath(tree);
  const projects = new Map<string, string | null>();
  for (const s of sessions.values()) {
    const path = s.workspace ?? s.cwd;
    if (!projects.has(path)) projects.set(path, s.project);
  }

  const seen = new Set<string>();
  const out: (RecentChat & { at: number })[] = [];
  for (const row of chatRows(tree)) {
    const session = row.selection?.chat;
    if (row.kind !== "chat" || !session || seen.has(session)) continue;
    seen.add(session);
    const path = row.selection?.workspace ?? "";
    const ws = workspaceRow(tree, path);
    const project = (ws && titles.get(ws.projectPath)) ?? projects.get(path)?.split("/").pop() ?? "";

    out.push({
      session,
      title: row.title,
      project,
      workspace: ws?.title ?? path,
      workspacePath: path,
      age: row.age,
      status: row.status,
      unread: row.fields.some((f) => f.field === "unread"),
      at: recency(snapshot, sessions.get(session)) ?? 0,
    });
  }

  out.sort((a, b) => b.at - a.at || (a.session < b.session ? -1 : 1));
  return out.slice(0, limit).map(({ at: _, ...r }) => r);
}

/** One palette result (PaletteItem). */
export type PaletteItem = {
  id: string;
  title: string;
  subtitle?: string;
  group: "action" | "workspace" | "chat" | "agent" | "prompt";
  shortcut?: string;
  status?: Status | null;
  recency?: number | null;
  disabledReason?: string | null;
  run: () => void;
};

export const PALETTE_GROUPS = [
  ["action", "Actions"],
  ["workspace", "Workspaces"],
  ["chat", "Chats"],
  ["agent", "Agents"],
  ["prompt", "Prompts"],
] as const;

/** An empty query lists recent items newest first, then the actions; ties keep the input order. A
 *  query ranks every item by jean's fuzzy search, the title weighing twice the subtitle. */
export function rankPalette(items: PaletteItem[], query: string): PaletteItem[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) {
    const recent = items
      .map((item, i) => ({ item, i }))
      .filter((x) => x.item.recency != null)
      .sort((a, b) => b.item.recency! - a.item.recency! || a.i - b.i)
      .map((x) => x.item);
    return [...recent, ...items.filter((i) => i.group === "action" && i.recency == null)];
  }
  const found = fuzzySearchItems(
    items.map((item) => ({ item, name: item.title, description: item.subtitle })),
    query.trim(),
    items.length,
  );
  return found.map((f) => f.item);
}

/** The palette's sections: Recent then Actions with no query, else the groups in order. */
export function paletteSections(items: PaletteItem[], query: string): { title: string; items: PaletteItem[] }[] {
  const ranked = rankPalette(items, query);
  const sections = query.trim()
    ? PALETTE_GROUPS.map(([g, title]) => ({ title, items: ranked.filter((i) => i.group === g) }))
    : [
        { title: "Recent", items: ranked.filter((i) => i.recency != null) },
        { title: "Actions", items: ranked.filter((i) => i.recency == null) },
      ];
  return sections.filter((s) => s.items.length);
}

/** Workspaces and their full chat catalog for Search, outside the sidebar projection. */
export function paletteSources(tree: TreeView | null, snapshot: Snapshot | null) {
  if (!tree) return [];
  const projectTitles = titlesByPath(tree);

  const sessions = sessionsById(snapshot);
  const grouped = new Map<string, { row: SidebarRow; info?: Session; at: number | null }[]>();
  for (const chat of chatRows(tree)) {
    const workspace = chat.selection?.workspace;
    if (!workspace) continue;
    const chats = grouped.get(workspace) ?? [];
    const info = sessions.get(chat.selection?.chat ?? "");
    chats.push({ row: chat, info, at: recency(snapshot, info) });
    grouped.set(workspace, chats);
  }

  const statusOrder: Status[] = ["blocked", "error", "working", "done", "ended"];
  return Object.entries(tree.workspaces).filter(([, w]) => !w.archived).map(([path, facts]) => {
    const chats = grouped.get(path) ?? [];
    const at = chats.reduce<number | null>((latest, { at: activity }) => {
      return latest == null ? activity : activity == null ? latest : Math.max(latest, activity);
    }, null);
    const status = statusOrder.find((state) => chats.some(({ row }) => row.status === state)) ?? null;
    const { pinned } = facts;
    return { path, facts, status, pinned, at, chats, project: projectTitles.get(facts.projectPath) ?? "" };
  }).sort((a, b) => Number(b.pinned) - Number(a.pinned) || (b.at ?? 0) - (a.at ?? 0) || a.path.localeCompare(b.path));
}

/** The first blocked chat after `current` in sidebar order, wrapping; null when none is blocked. */
export function nextBlocked(order: readonly string[], blocked: (session: string) => boolean, current: string | null): string | null {
  const from = current ? order.indexOf(current) : -1;
  for (let k = 1; k <= order.length; k++) {
    const s = order[(from + k + order.length) % order.length];
    if (s !== current && blocked(s)) return s;
  }
  return null;
}
