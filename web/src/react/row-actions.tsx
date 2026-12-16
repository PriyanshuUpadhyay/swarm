// A row's actions, for its right-click menu and for the ⌘ bar that shows them as icons while ⌘ is
// held over the row.

import { archiveWorkspace, deleteWorkspace, pruneWorkspace } from "../core/lifecycle-workspaces";
import { ArchiveIcon, ArchiveRestoreIcon, ChevronsDownUpIcon, ChevronsUpDownIcon, CopyIcon, FolderMinusIcon, MessageSquareIcon, PinIcon, PinOffIcon, PencilIcon, PlusIcon, SquareIcon, TerminalIcon, Trash2Icon, type LucideIcon } from "lucide-react";
import { useEffect, useRef, useState, type RefObject } from "react";
import type { App } from "../core/app";
import { archivedSession, projectTitle, workspaceRow, type NavRow } from "../core/nav";
import { canStartIn } from "../core/new-chat-places";
import { copyText as copy } from "./copy";

export const ROW = '[data-testid="tree-row"]';

export const rowOf = (app: App, el: Element | null): NavRow | undefined => {
  const id = el?.closest<HTMLElement>(ROW)?.dataset.id;
  return id ? app.state.rows.find((r) => r.id === id) : undefined;
};

export const SEP = "-";
/** One row action. `menuOnly` keeps it out of the ⌘ bar, where the row itself or its chevron does it. */
type RowAction = { label: string; icon?: LucideIcon; run: () => void; disabled?: boolean; menuOnly?: boolean };

/** The actions of one row, for its context menu and its ⌘ bar. SEP marks a menu separator. */
export function rowActions(app: App, row: NavRow): (RowAction | typeof SEP)[] {
  const r = row.row;
  const archive = app.state.treeName === "archived";
  const fold: RowAction | false = row.expanded !== null && {
    label: row.expanded ? "Collapse" : "Expand",
    icon: row.expanded ? ChevronsDownUpIcon : ChevronsUpDownIcon,
    run: () => app.sidebar.toggle(row.id),
    menuOnly: true,
  };
  let list: (RowAction | typeof SEP | false | undefined)[] = [];
  if (!r && row.kind === "project") {
    const { path, title } = row.section;
    list = [
      !archive && !!path && { label: "New Chat…", icon: PlusIcon, disabled: !canStartIn(app.state.tree, path), run: () => app.newChat.open(path) },
      { label: "Rename Project…", icon: PencilIcon, run: () => app.actions.renameProject(path ?? "", title) },
      !archive && !!path && { label: "Setup script…", icon: TerminalIcon, run: () => app.life.editSetupScript(path, title) },
      !!path && { label: "Remove Project…", icon: FolderMinusIcon, run: () => app.life.removeProject(path, title) },
      SEP,
      fold,
    ];
  } else if (!r) list = [fold];
  else if (r?.kind === "archived-chat") list = [{ label: "Unarchive chat", icon: ArchiveRestoreIcon, run: () => app.sidebar.unarchive(archivedSession(r.id)) }];
  else if (r?.kind === "chat" && !r.archived) {
    list = chatActions(app, r.selection?.chat ?? undefined, fold);
    const path = r.selection?.workspace;
    const groupedElsewhere = r.parentId !== null && r.parentId !== path;
    if (path && (r.standsForWorkspace || groupedElsewhere)) {
      list.push(SEP, ...workspaceActions(app, path, row, true));
    }
  } else if (r?.kind === "workspace" && (r.archived || archive)) {
    list = [
      { label: "Restore workspace", icon: ArchiveRestoreIcon, run: () => app.life.restoreWorkspace(r.id) },
      { label: "Remove worktree…", icon: Trash2Icon, run: () => void deleteWorkspace(app, r.id) },
    ];
  } else if (r?.kind === "workspace") {
    list = [...workspaceActions(app, r.id, row), SEP, fold, { label: "Copy path", icon: CopyIcon, run: () => void copy(r.id, "path") }];
  }
  // Drop the gaps, then any separator with nothing on one side of it.
  const out = list.filter((a): a is RowAction | typeof SEP => !!a);
  return out.filter((a, i) => a !== SEP || (i > 0 && i < out.length - 1 && out[i - 1] !== SEP));
}

function workspaceActions(app: App, path: string, row: NavRow, menuOnly = false): (RowAction | false)[] {
  const tree = app.state.tree;
  const facts = workspaceRow(tree, path);
  const project = projectTitle(tree, facts?.projectPath) ?? facts?.projectPath ?? row.section.title;

  return [
    { label: "New Chat…", icon: PlusIcon, disabled: !facts?.newChatEnabled, menuOnly, run: () => app.newChat.open(path) },
    row.row?.pinned
      ? { label: "Unpin workspace", icon: PinOffIcon, menuOnly, run: () => void app.navigation.choose({ op: "unpin", workspace: path }) }
      : { label: "Pin workspace", icon: PinIcon, menuOnly, run: () => void app.sidebar.pin(path) },
    { label: "Rename workspace…", icon: PencilIcon, menuOnly, run: () => app.actions.renameWorkspace(path) },
    { label: "Archive workspace", icon: ArchiveIcon, menuOnly, run: () => void archiveWorkspace(app, path) },
    { label: "Remove worktree…", icon: Trash2Icon, menuOnly, run: () => void deleteWorkspace(app, path) },
    facts?.missing === true && { label: "Prune worktree…", menuOnly, run: () => void pruneWorkspace(app, path, project) },
    row.section.folder && { label: "Remove Project…", icon: FolderMinusIcon, menuOnly, run: () => app.life.removeProject(row.section.path ?? "", row.section.title) },
  ];
}


function chatActions(app: App, session: string | undefined, fold: RowAction | false = false): (RowAction | typeof SEP | false)[] {
  return [
    { label: "Rename chat…", icon: PencilIcon, disabled: !session, run: () => session && app.actions.renameChat(session) },
    { label: "End chat…", icon: SquareIcon, disabled: !session, run: () => session && void app.life.endChat(session, false) },
    { label: "Archive chat", icon: ArchiveIcon, disabled: !session, run: () => session && void app.life.endChat(session, true) },
    SEP,
    !!session && { label: "Open chat", icon: MessageSquareIcon, run: () => app.navigation.openChat(session), menuOnly: true },
    fold,
    !!session && { label: "Copy session id", icon: CopyIcon, run: () => void copy(session, "session id") },
  ];
}

type Target = { title: string; actions: (RowAction | typeof SEP)[] };

export const treeTarget = (app: App) => (el: Element): Target | undefined => {
  const row = rowOf(app, el);
  return row && { title: row.row?.title ?? row.section.title, actions: rowActions(app, row) };
};

/** While ⌘ (or Ctrl) is held, the hovered row's actions show as icons over its right end. Like the
 *  other overlays it lives once per list; it sits inside the list so moving onto it keeps the row. */
export function RowBar({ listRef, select, target }: { listRef: RefObject<HTMLDivElement | null>; select: string; target: (el: Element) => Target | undefined }) {
  const [bar, setBar] = useState<{ el: Element; rect: DOMRect } | null>(null);
  const reset = useRef(() => {});

  useEffect(() => {
    const list = listRef.current;
    if (!list) return;
    let held = false;
    let ready = false;
    let picked = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let hovered: Element | null = null;
    // Rows style hover from `data-hover`, not `:hover`: after a drag WebKit keeps `:hover` on the
    // dropped row while the pointer events still report the leave.
    const mark = (next: Element | null) => {
      hovered?.removeAttribute("data-hover");
      hovered = next;
      hovered?.setAttribute("data-hover", "");
    };
    const update = () => {
      setBar(held && ready && !picked && hovered ? { el: hovered, rect: hovered.getBoundingClientRect() } : null);
    };
    const hold = (meta: boolean) => {
      if (meta === held) return;
      held = meta;
      ready = false;
      clearTimeout(timer);
      if (!held) picked = false;
      else timer = setTimeout(() => { ready = true; update(); }, 400);
    };
    const onDown = (e: PointerEvent) => {
      const el = e.target as Element;
      if (!(e.metaKey || e.ctrlKey) || !el.closest(select)) return;
      picked = true;
      clearTimeout(timer);
      update();
    };
    const onOver = (e: PointerEvent) => {
      const target = e.target as Element;
      if (target.closest(".row-bar")) return;
      const next = target.closest(select);
      const meta = e.metaKey || e.ctrlKey;
      if (next === hovered && meta === held) return;
      mark(next);
      hold(meta);
      update();
    };
    const onLeave = () => {
      mark(null);
      update();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Meta" && e.key !== "Control") return;
      const meta = e.type === "keydown";
      if (meta === held) return;
      hold(meta);
      update();
    };
    // ⌘-Tab away sends no keyup to this window.
    const onBlur = () => {
      hold(false);
      update();
    };
    const onScroll = () => hovered && held && update();
    reset.current = onLeave;
    list.addEventListener("pointerdown", onDown, true);
    list.addEventListener("pointerover", onOver);
    list.addEventListener("pointerleave", onLeave);
    list.addEventListener("scroll", onScroll, { passive: true });
    window.addEventListener("keydown", onKey);
    window.addEventListener("keyup", onKey);
    window.addEventListener("blur", onBlur);
    return () => {
      clearTimeout(timer);
      list.removeEventListener("pointerdown", onDown, true);
      list.removeEventListener("pointerover", onOver);
      list.removeEventListener("pointerleave", onLeave);
      list.removeEventListener("scroll", onScroll);
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("keyup", onKey);
      window.removeEventListener("blur", onBlur);
    };
  }, [listRef, select]);

  const hit = bar && target(bar.el);
  if (!bar || !hit) return null;
  const actions = hit.actions.filter((a): a is RowAction & { icon: LucideIcon } => a !== SEP && !!a.icon && !a.menuOnly);
  if (!actions.length) return null;
  return (
    <div
      role="toolbar"
      aria-label={`Actions for ${hit.title}`}
      data-testid="row-bar"
      className="row-bar"
      // Over the first line's right end, which a long title then runs under.
      style={{ top: bar.rect.top + 1, right: window.innerWidth - bar.rect.right + 4 }}
    >
      {actions.map((a) => (
        <button
          key={a.label}
          disabled={a.disabled}
          aria-label={a.label}
          data-tip={a.label}
          onClick={() => {
            reset.current();
            a.run();
          }}
        >
          <a.icon />
        </button>
      ))}
    </div>
  );
}
