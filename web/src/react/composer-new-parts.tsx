// The small parts of the new chat composer's chip row and menus (ADR 0149).

import type { KeyboardEvent, Ref } from "react";
import type { App } from "../core/app";
import type { Run } from "../core/composer";
import type { Target } from "../core/new-chat";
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
