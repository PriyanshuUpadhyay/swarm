// The small parts of the new chat composer's chip row and menus (ADR 0149).

import { useEffect, useRef, type KeyboardEvent, type Ref } from "react";
import type { App } from "../core/app";
import type { Run, SendKey } from "../core/composer";
import type { Target } from "../core/new-chat-places";
import { Kbd } from "../components/ui/kbd";
import { ErrorLine } from "./lifecycle-shared";
import { RunPicker, useRunCatalog } from "./run-picker";

/** ↑ ↓ Home End move the focus between a listbox's options. */
export function moveOption(e: KeyboardEvent<HTMLElement>) {
  const options = [...e.currentTarget.querySelectorAll<HTMLElement>('[role="option"]')];
  const at = options.indexOf(document.activeElement as HTMLElement);
  const next = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: options.length - 1 }[e.key];
  if (next === undefined) return;
  e.preventDefault();
  options[Math.max(0, Math.min(options.length - 1, next))]?.focus();
}

export function RunMenu({ app, draft, setDraft }: { app: App; draft: Run; setDraft: (run: Run) => void }) {
  const catalog = useRunCatalog(app, draft.provider);
  return (
    <div className="w-full max-w-[560px] rounded-xl border border-menu-border bg-popover text-popover-foreground">
      <RunPicker app={app} catalog={catalog} draft={draft} setDraft={setDraft} foot={
        <div className="grid gap-1 px-2 py-1.5">
          <span>A pick sets the run for this new chat.</span>
          <ErrorLine text={catalog.error} />
        </div>
      } />
    </div>
  );
}

export function Chip({ testid, on, title, disabled, onClick, children }: { testid: string; on: boolean; title: string; disabled?: boolean; onClick: () => void; children: React.ReactNode }) {
  return (
    <button type="button" data-testid={testid} aria-expanded={on} title={title} disabled={disabled} className="h-8 min-w-0 max-w-[320px] truncate rounded-md border border-border px-2 leading-[30px] hover:bg-hover aria-expanded:bg-selected disabled:pointer-events-none" onClick={onClick}>
      {children}
    </button>
  );
}

export function ComposerKeyHints({ sendKey, overlay }: { sendKey: SendKey; overlay: boolean }) {
  const startKey = sendKey === "return" ? "↵" : "⌘↵";
  const newLineKey = sendKey === "return" ? "⇧↵" : "↵";
  return (
    <p data-testid="new-chat-keys" className="px-3 text-xs text-muted-foreground">
      <Kbd>{startKey}</Kbd> start · <Kbd>{newLineKey}</Kbd> new line · <Kbd>⌘↑↓</Kbd> project{overlay ? <> · <Kbd>Esc</Kbd> close</> : null}
    </p>
  );
}

/** Visual list of projects in ⌘↑↓ order with step distance from the active project. */
export function ProjectList({ list, current, pick }: { list: Target[]; current: string; pick: (target: Target) => void }) {
  const activeRef = useRef<HTMLButtonElement>(null);
  const activeIndex = Math.max(0, list.findIndex((t) => t.cwd === current));

  useEffect(() => {
    activeRef.current?.scrollIntoView({ block: "nearest" });
  }, [current]);

  return (
    <aside className="flex h-[172px] min-w-0 flex-col gap-1.5 rounded-2xl border border-border p-3 text-sm" aria-label="Projects" data-testid="new-chat-projects">
      <div className="flex items-center justify-between gap-2 text-xs font-medium text-muted-foreground">
        <span>Projects</span>
        <span className="font-mono tabular-nums">{activeIndex + 1}/{list.length}</span>
      </div>
      <div className="grid min-h-0 flex-1 content-start gap-0.5 overflow-y-auto">
        {list.map((t, i) => {
          const selected = t.cwd === current;
          const step = selected ? null : i < activeIndex ? `↑${activeIndex - i}` : `↓${i - activeIndex}`;
          return (
            <button
              key={t.cwd}
              ref={selected ? activeRef : undefined}
              type="button"
              tabIndex={-1}
              aria-current={selected || undefined}
              title={t.title}
              className={`flex w-full min-w-0 items-center gap-2 rounded-md px-2 py-0.5 text-left ${selected ? "bg-selected font-medium text-foreground" : "text-muted-foreground hover:bg-hover hover:text-foreground"}`}
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => pick(t)}
            >
              <span className="min-w-0 flex-1 truncate">{t.title}</span>
              {step && <span className="shrink-0 font-mono text-xs text-muted-foreground tabular-nums">{step}</span>}
            </button>
          );
        })}
      </div>
    </aside>
  );
}

export function ProjectMenu({ ref, list, current, pick }: { ref: Ref<HTMLDivElement>; list: Target[]; current: string; pick: (target: Target) => void }) {
  return (
    <div ref={ref} role="listbox" aria-label="Project" data-testid="project-menu" className="grid max-h-[240px] overflow-y-auto rounded-md" onKeyDown={moveOption}>
      {list.map((t) => (
        <button key={t.cwd} type="button" role="option" aria-selected={t.cwd === current} className="flex gap-2 px-2 py-1.5 text-left hover:bg-hover focus-visible:bg-hover aria-selected:bg-selected" onClick={() => pick(t)}>
          <span className="flex-1 truncate">{t.title}</span>
          <span className="text-xs text-muted-foreground">{t.git ? "git" : "folder"}</span>
        </button>
      ))}
    </div>
  );
}
