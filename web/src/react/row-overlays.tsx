// One context menu, one tooltip and one hover card for a whole list of plain rows
// (decision 3). A Radix root per row would cost every key move and scroll frame. These components keep
// their own state, so a hover or a menu never re-renders the rows; they find the row from the DOM event.

import { ArchiveIcon, CopyIcon, SquareIcon } from "lucide-react";
import { useEffect, useState, type RefObject } from "react";
import type { App } from "../core/app";
import type { NavRow, SidebarRow } from "../core/nav";
import { ContextMenuContent, ContextMenuItem, ContextMenuLabel, ContextMenuSeparator } from "../components/ui/context-menu";
import { HoverCard, HoverCardContent, HoverCardTrigger } from "../components/ui/hover-card";
import { Tooltip, TooltipContent, TooltipTrigger } from "../components/ui/tooltip";
import { copyText as copy } from "./copy";
import { ROW, SEP, rowActions, rowOf } from "./row-actions";
import { StatusGlyph } from "./status";

const TIP_DELAY = 400;
const CARD_DELAY = 800;

const rowEl = (list: HTMLElement, id: string) => list.querySelector<HTMLElement>(`${ROW}[data-id="${CSS.escape(id)}"]`);

/** Content for the list's one ContextMenu; the row is the one under the right click. */
export function RowMenu({ app, listRef }: { app: App; listRef: RefObject<HTMLDivElement | null> }) {
  const [row, setRow] = useState<NavRow | null>(null);

  useEffect(() => {
    const list = listRef.current;
    if (!list) return;
    // A native listener runs before React's root listener, so Radix opens with the row already set.
    const onContextMenu = (e: MouseEvent) => {
      if ((e.target as Element).closest("a.pr-chip")) {
        e.stopPropagation();
        return;
      }
      const target = rowOf(app, e.target as Element);
      if (!target || (e.target as Element).closest("a") || ["more", "needs-you", "child", "archived"].includes(target.kind)) {
        // Off a row: no menu at all, not an empty one.
        e.preventDefault();
        e.stopPropagation();
        return;
      }
      list.querySelector('[data-menu="true"]')?.removeAttribute("data-menu");
      rowEl(list, target.id)?.setAttribute("data-menu", "true");
      setRow(target);
    };
    // Shift+F10 and the ContextMenu key open the focused row's menu. WebKit fires no contextmenu
    // for either, and Chromium none for Shift+F10, so one is sent at the row's corner.
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "ContextMenu" && !(e.key === "F10" && e.shiftKey)) return;
      const target = e.target as Element;
      const row = target.closest<HTMLElement>(ROW);
      if (!row || target.closest("a")) return;
      e.preventDefault();
      const r = row.getBoundingClientRect();
      row.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: r.left + 24, clientY: r.bottom, button: 2 }));
    };
    list.addEventListener("contextmenu", onContextMenu);
    list.addEventListener("keydown", onKey);
    return () => {
      list.removeEventListener("contextmenu", onContextMenu);
      list.removeEventListener("keydown", onKey);
    };
  }, [app, listRef]);

  const onClose = () => listRef.current?.querySelector('[data-menu="true"]')?.removeAttribute("data-menu");

  if (!row) return null;
  const r = row.row;
  const group = app.state.marked.has(row.id) ? app.sidebar.markedChats() : [];
  if (group.length > 1)
    return (
      <ContextMenuContent onCloseAutoFocus={onClose} onEscapeKeyDown={onClose} onPointerDownOutside={onClose} data-testid="row-menu">
        <ContextMenuLabel className="normal-case">{group.length} chats selected</ContextMenuLabel>
        <ContextMenuItem onSelect={() => void app.life.endChats(group, false)}>
          <SquareIcon /> End {group.length} chats…
        </ContextMenuItem>
        <ContextMenuItem onSelect={() => void app.life.endChats(group, true)}>
          <ArchiveIcon /> Archive {group.length} chats
        </ContextMenuItem>
        <ContextMenuSeparator />
        <ContextMenuItem onSelect={() => void copy(group.join("\n"), "session ids")}>
          <CopyIcon /> Copy session ids
        </ContextMenuItem>
        <ContextMenuItem onSelect={() => app.sidebar.clearMarked()}>Clear selection</ContextMenuItem>
      </ContextMenuContent>
    );
  const actions = rowActions(app, row);
  return (
    <ContextMenuContent onCloseAutoFocus={onClose} onEscapeKeyDown={onClose} onPointerDownOutside={onClose} data-testid="row-menu">
      <ContextMenuLabel className="max-w-[260px] truncate normal-case">{r ? r.title : row.section.title}</ContextMenuLabel>
      {actions.map((a, i) =>
        a === SEP ? (
          <ContextMenuSeparator key={i} />
        ) : (
          <ContextMenuItem key={i} disabled={a.disabled} onSelect={a.run}>
            {a.icon && <a.icon />} {a.label}
          </ContextMenuItem>
        ),
      )}
    </ContextMenuContent>
  );
}

type Anchor = { rect: DOMRect };
type Tip = Anchor & { text: string };
type Card = Anchor & { row: SidebarRow };

/** A fixed, invisible box over the hovered element; the Radix popup positions against it.
 *  The Radix trigger passes its ref and props through `asChild`, so they must reach the span. */
export function Ghost({ rect, ...props }: Anchor & React.ComponentProps<"span">) {
  return (
    <span
      {...props}
      aria-hidden
      className="pointer-events-none fixed"
      style={{ left: rect.left, top: rect.top, width: rect.width, height: rect.height }}
    />
  );
}

/** The list's one tooltip (for `data-tip` elements) and one hover card (for chat and workspace rows). */
export function RowHints({ app, listRef }: { app: App; listRef: RefObject<HTMLDivElement | null> }) {
  const [tip, setTip] = useState<Tip | null>(null);
  const [card, setCard] = useState<Card | null>(null);

  useEffect(() => {
    const list = listRef.current;
    if (!list) return;
    let tipTimer = 0;
    let cardTimer = 0;
    let tipEl: Element | null = null;
    let cardEl: Element | null = null;
    // Runs on every key press, so it does nothing when nothing is hovered.
    const hide = () => {
      if (!tipEl && !cardEl) return;
      clearTimeout(tipTimer);
      clearTimeout(cardTimer);
      tipEl = cardEl = null;
      setTip(null);
      setCard(null);
    };
    const onOver = (e: PointerEvent) => {
      const target = e.target as Element;
      const nextTip = target.closest("[data-tip]");
      if (nextTip !== tipEl) {
        tipEl = nextTip;
        clearTimeout(tipTimer);
        setTip(null);
        if (nextTip)
          tipTimer = window.setTimeout(() => setTip({ rect: nextTip.getBoundingClientRect(), text: nextTip.getAttribute("data-tip")! }), TIP_DELAY);
      }
      const nextCard = target.closest(`${ROW}:is([data-kind="chat"],[data-kind="workspace"])`);
      if (nextCard !== cardEl) {
        cardEl = nextCard;
        clearTimeout(cardTimer);
        setCard(null);
        const row = rowOf(app, nextCard)?.row;
        if (nextCard && row) cardTimer = window.setTimeout(() => setCard({ rect: nextCard.getBoundingClientRect(), row }), CARD_DELAY);
      }
    };
    list.addEventListener("pointerover", onOver);
    list.addEventListener("pointerleave", hide);
    list.addEventListener("pointerdown", hide);
    list.addEventListener("contextmenu", hide);
    list.addEventListener("dragstart", hide);
    list.addEventListener("scroll", hide, { passive: true });
    window.addEventListener("keydown", hide);
    return () => {
      hide();
      list.removeEventListener("pointerover", onOver);
      list.removeEventListener("pointerleave", hide);
      list.removeEventListener("pointerdown", hide);
      list.removeEventListener("contextmenu", hide);
      list.removeEventListener("dragstart", hide);
      list.removeEventListener("scroll", hide);
      window.removeEventListener("keydown", hide);
    };
  }, [app, listRef]);

  return (
    <>
      <Tooltip open={tip !== null} onOpenChange={(open) => !open && setTip(null)}>
        <TooltipTrigger asChild>{tip ? <Ghost rect={tip.rect} /> : <span hidden />}</TooltipTrigger>
        {tip && <TooltipContent side="top">{tip.text}</TooltipContent>}
      </Tooltip>
      <HoverCard open={card !== null && tip === null} onOpenChange={(open) => !open && setCard(null)}>
        <HoverCardTrigger asChild>{card ? <Ghost rect={card.rect} /> : <span hidden />}</HoverCardTrigger>
        {card && (
          <HoverCardContent side="right" align="start" sideOffset={10}>
            <RowCard row={card.row} />
          </HoverCardContent>
        )}
      </HoverCard>
    </>
  );
}

/** The row's help text (its title and path), status counts and detail. */
function RowCard({ row }: { row: SidebarRow }) {
  const [title, ...rest] = row.help.split("\n");
  return (
    <div className="grid gap-1.5">
      <div className="flex items-start gap-1.5">
        <span className="min-w-0 flex-1 font-medium wrap-anywhere">{title || row.title}</span>
        {row.status && <StatusGlyph status={row.status} />}
      </div>
      {rest.length > 0 && <div className="font-mono text-xs break-all whitespace-pre-wrap text-muted-foreground">{rest.join("\n")}</div>}
      <div className="flex flex-wrap gap-3 text-xs text-muted-foreground">
        <span className="capitalize">{row.kind}</span>
        {row.detail && <span>{row.detail}</span>}
        {row.counts.map((c) => (
          <span key={c.status} className="inline-flex items-center gap-1">
            <StatusGlyph status={c.status} /> {c.count}
          </span>
        ))}
        {row.selection?.chat && <span className="font-mono">{row.selection?.chat.slice(0, 8)}</span>}
      </div>
    </div>
  );
}
