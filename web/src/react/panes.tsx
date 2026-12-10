// The chat page, then columns of child agent panes that scroll in from the right with no snap
// (ADR 0030). The owner drags a column's edge to size every column and the line in a two-pane
// column to split it; a double-click resets (ADR 0026). One context menu serves every pane header
// (decision 3).

import { message, readStore, writeStore } from "../core/app-types";
import { CopyIcon, Maximize2Icon, Minimize2Icon, PowerIcon, SquareIcon, TerminalIcon } from "lucide-react";
import { Fragment, useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import { flushSync } from "react-dom";
import type { App } from "../core/app";
import type { Pane, Strip } from "../core/app-types";
import { attachCommand, chatWidth, columns, columnWidth, midTurn, saveSplit, splitShare, waitingMessage, type PaneCell, type PaneWidths } from "../core/panes";
import { Button } from "../components/ui/button";
import { ContextMenu, ContextMenuContent, ContextMenuItem, ContextMenuLabel, ContextMenuTrigger } from "../components/ui/context-menu";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "../components/ui/dialog";
import { PromptCard } from "./prompt-card";
import { copyText } from "./copy";
import { showError } from "./errors";
import { StatusGlyph } from "./status";
import { SubagentOverlay } from "./subagent-chat";
import { ChatView, PaneBody } from "./transcript";
import { inputOf } from "../core/focus";

// Kept in the browser until P2 serves view state.
const WIDTHS_KEY = "swarm.panes.widths";
/** A grip's width in px; it sits on the trailing edge of the chat page and of each column. */
const GRIP = 7;

function readWidths(): PaneWidths {
  try {
    return JSON.parse(readStore(WIDTHS_KEY) ?? "{}") ?? {};
  } catch {
    return {};
  }
}

type Action = { title: string; label: string; icon: React.ReactNode; disabled?: boolean; run: () => void };

const failed = (err: unknown) => showError(message(err));

export function PaneStrip({ app }: { app: App }) {
  const strip = useSyncExternalStore(app.subscribe, () => app.state.strip);
  const openId = useSyncExternalStore(app.subscribe, () => app.state.openId);
  const { cells } = strip;
  const hasPanes = cells.length > 0;
  const scroller = useRef<HTMLDivElement>(null);
  const aside = useRef<HTMLElement>(null);
  // A mutable box, not state: a drag changes widths without a render.
  const [widths] = useState<{ current: PaneWidths }>(() => ({ current: readWidths() }));
  const [menu, setMenu] = useState<string | null>(null);
  const [closing, setClosing] = useState<string | null>(null);
  const cols = columns(cells.length).map((col) => col.map((i) => cells[i]));

  const save = () => writeStore(WIDTHS_KEY, JSON.stringify(widths.current));
  const main = () => scroller.current?.clientWidth ?? 0;
  /** The chat page's width with the columns there are now, for a drag that starts from it. */
  const chatNow = () => chatWidth(main(), widths.current.chat, cols.length * columnWidth(main(), widths.current.column));
  /** Sets the chat page and column widths from the main area, the column count and the saved drags. */
  const layout = () => {
    const el = scroller.current;
    if (!el) return;
    if (!hasPanes) {
      el.style.removeProperty("--chat-w");
      return;
    }
    el.style.setProperty("--chat-w", `${chatNow() - GRIP}px`);
    el.style.setProperty("--col-w", `${columnWidth(main(), widths.current.column) - GRIP}px`);
  };

  // A column that comes or goes moves the chat page's edge. The new widths apply at once and the
  // chat's text and the columns slide from where they were, on transform only (FLIP). Opening or
  // reloading a chat that has columns lays them out with no slide.
  const slidFor = useRef<string | null | undefined>(undefined);
  useLayoutEffect(() => {
    const el = scroller.current;
    const chat = el?.querySelector<HTMLElement>(".strip-chat");
    if (!el || !chat) return;
    const before = chat.offsetWidth;
    layout();
    const shift = before - chat.offsetWidth;
    const same = slidFor.current === openId;
    slidFor.current = openId;
    if (same && shift && !matchMedia("(prefers-reduced-motion: reduce)").matches) {
      const slide = (target: Element | null, from: number) =>
        target?.animate([{ transform: `translateX(${from}px)` }, { transform: "none" }], { duration: 240, easing: "cubic-bezier(0.23, 1, 0.32, 1)" });
      for (const child of chat.children) slide(child, shift / 2);
      slide(aside.current, shift);
    }
    const observer = new ResizeObserver(layout);
    observer.observe(el);
    return () => observer.disconnect();
  }, [cols.length, openId]);

  // Another chat starts at its chat page.
  useLayoutEffect(() => {
    if (scroller.current) scroller.current.scrollLeft = 0;
  }, [openId]);

  // A key or "Show column" moved focus: scroll to the pane with no animation, and move the keyboard.
  const seen = useRef(strip.revealSeq);
  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el || seen.current === strip.revealSeq) return;
    seen.current = strip.revealSeq;
    const pane = strip.reveal === null ? null : el.querySelector<HTMLElement>(`[data-pane="${CSS.escape(strip.reveal)}"]`);
    if (!pane) {
      el.scrollLeft = 0;
      // ⌘L has already put the keyboard in the chat's composer.
      const chat = el.querySelector(".strip-chat");
      if (chat && !chat.contains(document.activeElement)) inputOf(chat)?.focus();
      return;
    }
    const col = pane.closest<HTMLElement>(".strip-col")!;
    if (col.offsetLeft < el.scrollLeft) el.scrollLeft = col.offsetLeft;
    else if (col.offsetLeft + col.offsetWidth + GRIP > el.scrollLeft + el.clientWidth) el.scrollLeft = col.offsetLeft + col.offsetWidth + GRIP - el.clientWidth;
    inputOf(pane)?.focus();
  }, [strip.revealSeq]);

  // The menu is for the header under the right click. This listener runs before React's root
  // listener, so the trigger is already off when the click is not on a header, and the transcript's
  // own menu or the browser's shows instead.
  useEffect(() => {
    const el = aside.current;
    if (!el) return;
    const onContextMenu = (e: MouseEvent) => {
      const id = (e.target as Element).closest<HTMLElement>("[data-pane-head]")?.dataset.paneHead ?? null;
      flushSync(() => setMenu(id));
    };
    el.addEventListener("contextmenu", onContextMenu);
    return () => el.removeEventListener("contextmenu", onContextMenu);
  }, [openId]);

  const actions = (cell: PaneCell): Action[] => {
    const zoomed = strip.zoomed === cell.id;
    const list: Action[] = [
      // stopPane never rejects: a failure shows in the child's banner.
      { title: "Stop", label: `Stop ${cell.id}`, icon: <SquareIcon className="fill-current" />, disabled: !cell.inTurn, run: () => void app.panes.stopPane(cell.id) },
      {
        title: "Close agent…",
        label: `Close agent ${cell.id}`,
        icon: <PowerIcon />,
        // Only a child in a turn asks first (SwarmAgentCell.requiresCloseConfirmation).
        run: () => (midTurn(cell.status) ? setClosing(cell.id) : void app.panes.closePane(cell.id).catch(failed)),
      },
      { title: "Copy id", label: `Copy id of ${cell.id}`, icon: <CopyIcon />, run: () => void copyText(cell.id, "agent id") },
      { title: "Copy attach command", label: `Copy attach command for ${cell.id}`, icon: <TerminalIcon />, run: () => void copyText(attachCommand(cell.id), "attach command") },
      {
        title: zoomed ? "Return to the strip (⇧⌘↩)" : "Zoom pane (⇧⌘↩)",
        label: `${zoomed ? "Unzoom" : "Zoom"} ${cell.id}`,
        icon: zoomed ? <Minimize2Icon /> : <Maximize2Icon />,
        run: () => app.panes.toggleZoom(cell.id),
      },
    ];
    return list;
  };

  const dragStart = useRef(0);
  const dragColumn = useRef({ width: 0, offset: 0, chat: 0 });
  /** Every column changes width, so the strip scrolls by the change of the columns before this
   *  one. Its leading edge stays put, and the dragged edge follows the pointer. */
  const resizeColumns = (preferred: number | null, index: number, start: { width: number; offset: number; chat: number }) => {
    const width = columnWidth(main(), preferred);
    // A drag keeps the chat page at its width, as a drag of the chat's edge does, so the dragged
    // edge follows the pointer. A reset or a press with no move leaves the chat as it is.
    const chat = preferred !== null && preferred !== start.width ? (widths.current.chat ?? start.chat) : widths.current.chat;
    widths.current = { ...widths.current, chat, column: preferred === null ? undefined : width };
    layout();
    scroller.current!.scrollLeft = start.offset + index * (width - start.width);
  };
  const columnStart = () => ({ width: columnWidth(main(), widths.current.column), offset: scroller.current!.scrollLeft, chat: chatNow() });
  const setSplit = (el: HTMLElement, column: string, share: number | null) => {
    el.style.setProperty("--split", String(splitShare(share)));
    widths.current = saveSplit(widths.current, openId!, cols.map((c) => c[0].id), column, share === null ? null : splitShare(share));
  };

  const menuCell = cells.find((c) => c.id === menu);
  const pane = (cell: PaneCell) => (
    <PaneView
      key={cell.id}
      app={app}
      cell={cell}
      pane={strip.panes.get(cell.id)!}
      focused={strip.focused === cell.id}
      zoomed={strip.zoomed === cell.id}
      actions={actions(cell)}
    />
  );

  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col">
      {/* A zoomed pane fills this box, over the strip. */}
      <div className="relative min-h-0 flex-1">
        <div ref={scroller} className="strip" data-panes={hasPanes} data-testid="strip">
          <section inert={!!strip.zoomed} className="strip-chat" onPointerDownCapture={() => app.panes.paneFocused(null)} onFocusCapture={() => app.panes.paneFocused(null)}>
            <Asking app={app} strip={strip} />
            <ChatView app={app} />
            <SubagentOverlay app={app} />
          </section>
          {hasPanes && (
            <Grip
              inactive={!!strip.zoomed}
              axis="x"
              label="Chat page width"
              onStart={() => (dragStart.current = chatNow())}
              onDrag={(dx) => {
                widths.current = { ...widths.current, chat: chatWidth(main(), dragStart.current + dx) };
                layout();
              }}
              onEnd={save}
              onReset={() => {
                widths.current = { ...widths.current, chat: undefined };
                layout();
                save();
              }}
            />
          )}
          <ContextMenu>
            <ContextMenuTrigger asChild disabled={!menuCell}>
              <aside ref={aside} key={openId} data-testid="pane-strip" aria-label="Agent panes" className="flex shrink-0 empty:hidden">
                {cols.map((col, index) => (
                  <Fragment key={col[0].id}>
                    <div className="strip-col" style={{ "--split": splitShare(widths.current.splits?.[openId!]?.[col[0].id]) } as React.CSSProperties}>
                      {pane(col[0])}
                      {col[1] && (
                        <Grip
                          inactive={!!strip.zoomed}
                          axis="y"
                          label={`Split of ${col[0].id}`}
                          onStart={(el) => (dragStart.current = Number(el.parentElement!.style.getPropertyValue("--split")))}
                          onDrag={(dy, el) => setSplit(el.parentElement!, col[0].id, dragStart.current + dy / Math.max(el.parentElement!.clientHeight, 1))}
                          onEnd={save}
                          onReset={(el) => {
                            setSplit(el.parentElement!, col[0].id, null);
                            save();
                          }}
                        />
                      )}
                      {col[1] && pane(col[1])}
                    </div>
                    <Grip
                      inactive={!!strip.zoomed}
                      axis="x"
                      label="Agent column width"
                      onStart={() => (dragColumn.current = columnStart())}
                      onDrag={(dx) => resizeColumns(dragColumn.current.width + dx, index, dragColumn.current)}
                      onEnd={save}
                      onReset={() => {
                        resizeColumns(null, index, columnStart());
                        save();
                      }}
                    />
                  </Fragment>
                ))}
              </aside>
            </ContextMenuTrigger>
            {menuCell && (
              <ContextMenuContent>
                <ContextMenuLabel className="max-w-[260px] truncate normal-case">{menuCell.id}</ContextMenuLabel>
                {actions(menuCell).map((a) => (
                  <ContextMenuItem key={a.label} disabled={a.disabled} onSelect={a.run}>
                    {a.icon} {a.title}
                  </ContextMenuItem>
                ))}
              </ContextMenuContent>
            )}
          </ContextMenu>
        </div>
      </div>
      <Dialog open={closing !== null} onOpenChange={(open) => !open && setClosing(null)}>
        <DialogContent className="top-1/3 grid w-[min(420px,calc(100vw-32px))] gap-3 p-5" data-testid="close-agent">
          <DialogTitle>Close “{closing}”?</DialogTitle>
          <DialogDescription>“{closing}” is in a turn. Closing the agent stops it.</DialogDescription>
          <div className="flex justify-end gap-2">
            <Button variant="outline" onClick={() => setClosing(null)}>
              Cancel
            </Button>
            <Button
              variant="destructive"
              onClick={() => {
                void app.panes.closePane(closing!).catch(failed);
                setClosing(null);
              }}
            >
              Close Agent
            </Button>
          </div>
        </DialogContent>
      </Dialog>
    </div>
  );
}

/** Each child's question also shows on the chat page, so the owner can answer it while the strip
 *  is scrolled away (ADR 0029). */
function Asking({ app, strip }: { app: App; strip: Strip }) {
  const asking = strip.cells.flatMap((cell) => {
    const pane = strip.panes.get(cell.id);
    const prompt = pane?.composer?.agent.prompt;
    return pane?.composer && prompt ? [{ cell, pane, prompt, state: pane.composer.state }] : [];
  });
  if (!asking.length) return null;
  return (
    <div className="max-h-[40%] shrink-0 overflow-y-auto px-6 pt-3" data-testid="asking">
      <div className="mx-auto grid max-w-[820px] gap-2">
        {asking.map(({ cell, pane, prompt, state }) => (
          <PromptCard key={cell.id} app={app} sessionId={pane.id} who={cell.id} prompt={prompt} state={state} showColumn={() => app.panes.focusPane(cell.id)} />
        ))}
      </div>
    </div>
  );
}

/** A pane edge supports pointer and keyboard resize. `onDrag` gets the travel along its axis. */
function Grip({
  axis,
  inactive,
  label,
  onStart,
  onDrag,
  onEnd,
  onReset,
}: {
  axis: "x" | "y";
  inactive: boolean;
  label: string;
  onStart: (el: HTMLElement) => void;
  onDrag: (travel: number, el: HTMLElement) => void;
  onEnd: () => void;
  onReset: (el: HTMLElement) => void;
}) {
  const element = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState({ now: 0, max: 0 });
  useEffect(() => {
    const el = element.current;
    const previous = el?.previousElementSibling as HTMLElement | null;
    const parent = el?.parentElement;
    if (!previous || !parent) return;
    const measure = () => setSize({ now: axis === "x" ? previous.clientWidth : previous.clientHeight, max: axis === "x" ? Math.max(previous.clientWidth, parent.closest(".strip")?.clientWidth ?? parent.clientWidth) : parent.clientHeight });
    const observer = new ResizeObserver(measure);
    observer.observe(previous);
    observer.observe(parent);
    measure();
    return () => observer.disconnect();
  }, [axis]);
  const start = useRef<number | null>(null);
  const at = (e: React.PointerEvent) => (axis === "x" ? e.clientX : e.clientY);
  const end = () => {
    if (start.current === null) return;
    start.current = null;
    onEnd();
  };
  return (
    <div
      ref={element}
      role="separator"
      tabIndex={inactive ? -1 : 0}
      aria-hidden={inactive || undefined}
      aria-valuemin={0}
      aria-valuemax={size.max}
      aria-valuenow={size.now}
      onKeyDown={(e) => {
        if (e.metaKey || e.ctrlKey || e.altKey) return;
        if (e.key === "Home") { e.preventDefault(); onReset(e.currentTarget); return; }
        const by = axis === "x" ? { ArrowLeft: -20, ArrowRight: 20 }[e.key] : { ArrowUp: -20, ArrowDown: 20 }[e.key];
        if (by === undefined) return;
        e.preventDefault();
        onStart(e.currentTarget);
        onDrag(by * (e.shiftKey ? 5 : 1), e.currentTarget);
        onEnd();
      }}
      aria-orientation={axis === "x" ? "vertical" : "horizontal"}
      aria-label={label}
      title="Drag or use arrow keys to resize; Home or double-click resets"
      className={`grip ${axis}`}
      data-testid="grip"
      onPointerDown={(e) => {
        if (e.button !== 0) return;
        e.currentTarget.setPointerCapture(e.pointerId);
        start.current = at(e);
        onStart(e.currentTarget);
      }}
      onPointerMove={(e) => start.current !== null && onDrag(at(e) - start.current, e.currentTarget)}
      onPointerUp={end}
      onPointerCancel={end}
      onDoubleClick={(e) => onReset(e.currentTarget)}
    />
  );
}

function PaneView({ app, cell, pane, focused, zoomed, actions }: { app: App; cell: PaneCell; pane: Pane; focused: boolean; zoomed: boolean; actions: Action[] }) {
  const ref = useRef<HTMLElement>(null);
  // Only a column on screen follows its log.
  useEffect(() => {
    const observer = new IntersectionObserver((entries) => app.panes.setPaneVisible(cell.id, entries[entries.length - 1].isIntersecting));
    observer.observe(ref.current!);
    return () => {
      observer.disconnect();
      app.panes.setPaneVisible(cell.id, false);
    };
  }, [app, cell.id]);
  const focus = () => app.panes.paneFocused(cell.id);
  return (
    <section
      ref={ref}
      className="pane"
      data-testid="pane"
      data-pane={cell.id}
      data-status={cell.status}
      data-focused={focused}
      inert={!!app.state.strip.zoomed && !zoomed}
      data-zoomed={zoomed}
      aria-label={`Agent ${cell.id}`}
      onPointerDownCapture={focus}
      onFocusCapture={focus}
    >
      <header className="pane-head" data-pane-head={cell.id} aria-label={`Controls for ${cell.id}`}>
        <StatusGlyph status={cell.status} />
        <span className="max-w-[50%] shrink-0 truncate font-semibold">{cell.id}</span>
        <span className="min-w-0 flex-1 truncate text-muted-foreground">
          {cell.role} · {cell.model}
        </span>
        {actions.map((a) => (
          <button key={a.label} type="button" className="icon-btn" aria-label={a.label} title={a.title} disabled={a.disabled} onClick={a.run}>
            {a.icon}
          </button>
        ))}
      </header>
      <div className="pane-body">
        <PaneBody app={app} pane={pane} empty={waitingMessage(cell.provider)} />
      </div>
    </section>
  );
}
