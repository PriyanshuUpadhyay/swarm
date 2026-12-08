// Shared settings controls, labels, and state hooks.

import { useEffect, useState, useSyncExternalStore, type ReactNode } from "react";
import type { App } from "../core/app";
import { cliName } from "../core/composer";
import type { SettingsState } from "../core/settings";

const label = cliName;

function useSettings<K extends keyof SettingsState>(app: App, key: K): SettingsState[K] {
  return useSyncExternalStore(app.settings.subscribe, () => app.settings.state[key]);
}

/** Seconds since 1970, again each `ms`. */
function useNow(ms: number) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const id = setInterval(() => setNow(Date.now()), ms);
    return () => clearInterval(id);
  }, [ms]);
  return now;
}

function Row({ title, detail, htmlFor, live, children }: { title: string; detail?: string; htmlFor?: string; live?: boolean; children: ReactNode }) {
  return (
    <div className="flex items-center gap-4">
      <div className="min-w-0 flex-1">
        {htmlFor ? (
          <label htmlFor={htmlFor} className="text-sm">
            {title}
          </label>
        ) : (
          <div className="text-sm">{title}</div>
        )}
        {detail && (
          <div className="text-xs break-words text-muted-foreground" role={live ? "status" : undefined}>
            {detail}
          </div>
        )}
      </div>
      {children}
    </div>
  );
}

/** `busy` ignores input but keeps focus, which `disabled` would drop to the page body. */
function Toggle({ label: name, checked, onChange, testid, id, disabled, busy }: { label: string; checked: boolean; onChange: (on: boolean) => void; testid: string; id?: string; disabled?: boolean; busy?: boolean }) {
  return <input type="checkbox" role="switch" className="toggle" id={id} disabled={disabled} aria-label={name} aria-busy={busy || undefined} aria-disabled={busy || undefined} data-testid={testid} checked={checked} onChange={(e) => !busy && onChange(e.target.checked)} />;
}


export { label, Row, Segmented, Toggle, useSettings, useNow };

// With fitContent, the 4rem cap leaves 1rem for the Row gap and 3rem for the row title.
function Segmented<T extends string>({ label: name, value, options, onChange, testid, fitContent }: { label: string; value: T; options: [T, string][]; onChange: (v: T) => void; testid: string; fitContent?: boolean }) {
  const selectedIndex = options.findIndex(([v]) => v === value);
  return (
    <div role="radiogroup" aria-label={name} className={`view-switch ${fitContent ? "w-fit max-w-full [&>button]:basis-auto! [&>button]:h-auto! [&>button]:min-h-6 [&>button]:px-2" : "w-56"}`} data-testid={testid} onKeyDown={(e) => {
      // A radiogroup is one tab stop; the arrow keys move the choice (WAI-ARIA radio group).
      const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[e.key];
      if (!step) return;
      e.preventDefault();
      const base = selectedIndex >= 0 ? selectedIndex : step > 0 ? -1 : 0;
      const next = options[(base + step + options.length) % options.length][0];
      onChange(next);
      e.currentTarget.querySelector<HTMLElement>(`[data-value="${next}"]`)?.focus();
    }}>
      {options.map(([v, text], i) => (
        <button key={v} type="button" role="radio" aria-checked={value === v} tabIndex={selectedIndex === i || (selectedIndex < 0 && i === 0) ? 0 : -1} data-value={v} onClick={() => value !== v && onChange(v)}>
          {text}
        </button>
      ))}
    </div>
  );
}
