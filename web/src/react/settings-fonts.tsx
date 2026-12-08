// Font preset row plus an inline searchable picker for fonts installed on this Mac.

import { CheckIcon, ChevronDownIcon, ChevronUpIcon, SearchIcon } from "lucide-react";
import { useEffect, useMemo, useRef, useState, type KeyboardEvent, type RefObject } from "react";
import type { App } from "../core/app";
import type { Load } from "../core/changes";
import { validFontChoice } from "../core/nav";
import type { SystemFont } from "../core/settings-types";
import { Button } from "../components/ui/button";
import { Input } from "../components/ui/input";
import { customFontStack } from "./appearance";
import { Row, Segmented, useSettings } from "./settings-shared";

type FontKind = "sans" | "mono";

export type FontOption = { family: string; mono: boolean; custom?: boolean };

/** Filters installed fonts by substring and orders monospace faces first when picking a code font. */
export function filterFonts(fonts: readonly SystemFont[], query: string, preferMono: boolean): FontOption[] {
  const trimmed = query.trim();
  const needle = trimmed.toLowerCase();
  const matched = needle ? fonts.filter((f) => f.family.toLowerCase().includes(needle)) : [...fonts];
  const ordered = preferMono
    ? [...matched.filter((f) => f.mono), ...matched.filter((f) => !f.mono)]
    : matched;
  const list: FontOption[] = ordered.map((f) => ({ family: f.family, mono: f.mono }));
  const exact = needle ? list.some((f) => f.family.toLowerCase() === needle) : true;
  if (trimmed && !exact && validFontChoice(trimmed)) {
    list.push({ family: trimmed, mono: preferMono, custom: true });
  }
  return list;
}

function FontList({
  title,
  kind,
  value,
  query,
  items,
  active,
  listRef,
  onHover,
  onPick,
}: {
  title: string;
  kind: FontKind;
  value: string;
  query: string;
  items: readonly FontOption[];
  active: number;
  listRef: RefObject<HTMLDivElement | null>;
  onHover: (index: number) => void;
  onPick: (family: string) => void;
}) {
  const showMonoGroups = kind === "mono" && !query.trim() && items.some((f) => f.mono) && items.some((f) => !f.mono);
  const firstOther = showMonoGroups ? items.findIndex((f) => !f.mono) : -1;
  return (
    <div ref={listRef} role="listbox" aria-label={`Installed ${title.toLowerCase()}s`} className="max-h-52 overflow-y-auto">
      {items.length === 0 ? (
        <div className="px-2 py-3 text-xs text-muted-foreground">
          {query.trim() ? "No matching fonts." : "No installed fonts found. Type a font name above."}
        </div>
      ) : (
        items.map((item, i) => (
          <div key={`${item.custom ? "custom:" : ""}${item.family}`}>
            {showMonoGroups && i === 0 && (
              <div className="px-2 pt-1 pb-0.5 text-xs font-medium text-muted-foreground">Monospace</div>
            )}
            {showMonoGroups && i === firstOther && (
              <div className="mt-1 border-t border-border px-2 pt-2 pb-0.5 text-xs font-medium text-muted-foreground">Other fonts</div>
            )}
            <button
              type="button"
              role="option"
              aria-selected={value === item.family}
              data-font-index={i}
              data-font-family={item.family}
              className={`flex w-full items-center gap-2 rounded-md px-2 py-1 text-left text-sm ${i === active ? "bg-menu-hover text-foreground" : "text-foreground hover:bg-menu-hover"}`}
              onMouseEnter={() => onHover(i)}
              onClick={() => onPick(item.family)}
            >
              <span
                className="min-w-0 flex-1 truncate"
                style={item.custom ? undefined : { fontFamily: customFontStack(item.family, kind) }}
              >
                {item.custom ? `Use “${item.family}”` : item.family}
              </span>
              {value === item.family && <CheckIcon className="size-3.5 shrink-0 text-foreground" aria-hidden />}
            </button>
          </div>
        ))
      )}
    </div>
  );
}

function handleSearchKey(
  e: KeyboardEvent<HTMLInputElement>,
  items: readonly FontOption[],
  clamped: number,
  move: (delta: number) => void,
  onPick: (family: string) => void,
  onClose: () => void,
) {
  if (e.key === "Escape") {
    e.preventDefault();
    onClose();
  } else if (e.key === "ArrowDown") {
    e.preventDefault();
    move(1);
  } else if (e.key === "ArrowUp") {
    e.preventDefault();
    move(-1);
  } else if (e.key === "Enter" && items[clamped]) {
    e.preventDefault();
    onPick(items[clamped].family);
  }
}

function FontPicker({
  app,
  title,
  kind,
  testid,
  value,
  fonts,
  onPick,
  onClose,
}: {
  app: App;
  title: string;
  kind: FontKind;
  testid: string;
  value: string;
  fonts: Load<SystemFont[]>;
  onPick: (family: string) => void;
  onClose: () => void;
}) {
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  const items = useMemo(
    () => filterFonts(fonts.state === "ready" ? fonts.data : [], query, kind === "mono"),
    [fonts, query, kind],
  );
  const clamped = items.length ? Math.min(active, items.length - 1) : 0;

  useEffect(() => {
    inputRef.current?.focus();
    const state = app.settings.state.fonts.state;
    if (state === "idle" || state === "error") void app.settings.loadFonts();
  }, [app]);

  const move = (delta: number) => {
    if (!items.length) return;
    const next = (clamped + delta + items.length) % items.length;
    setActive(next);
    listRef.current?.querySelector<HTMLElement>(`[data-font-index="${next}"]`)?.scrollIntoView({ block: "nearest" });
  };

  return (
    <div
      data-settings-inline
      data-testid={`${testid}-picker`}
      className="grid gap-2 rounded-xl border border-menu-border bg-popover p-2 shadow-2"
    >
      <div className="relative flex items-center gap-1.5">
        <SearchIcon className="pointer-events-none absolute left-2.5 size-3.5 text-muted-foreground" aria-hidden />
        <Input
          ref={inputRef}
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setActive(0);
          }}
          onKeyDown={(e) => handleSearchKey(e, items, clamped, move, onPick, onClose)}
          placeholder="Search installed fonts…"
          aria-label={`Search ${title.toLowerCase()}s`}
          data-testid={`${testid}-search`}
          spellCheck={false}
          autoComplete="off"
          className="flex-1 pl-8"
        />
        <Button type="button" size="sm" variant="ghost" onClick={onClose}>
          Done
        </Button>
      </div>
      {fonts.state === "loading" && (
        <div className="px-2 py-3 text-xs text-muted-foreground">Loading installed fonts…</div>
      )}
      {fonts.state === "error" && (
        <div className="flex items-center justify-between gap-2 px-2 py-1 text-xs text-failed">
          <span className="truncate">{fonts.error}</span>
          <Button type="button" size="sm" variant="outline" onClick={() => void app.settings.loadFonts()}>
            Retry
          </Button>
        </div>
      )}
      {fonts.state !== "loading" && (
        <FontList
          title={title}
          kind={kind}
          value={value}
          query={query}
          items={items}
          active={clamped}
          listRef={listRef}
          onHover={setActive}
          onPick={onPick}
        />
      )}
    </div>
  );
}

export function FontRow({
  app,
  title,
  kind,
  testid,
  value,
  presets,
  onChange,
}: {
  app: App;
  title: string;
  kind: FontKind;
  testid: string;
  value: string;
  presets: [string, string][];
  onChange: (value: string) => void;
}) {
  const fonts = useSettings(app, "fonts");
  const [open, setOpen] = useState(false);
  const toggleRef = useRef<HTMLButtonElement>(null);
  const isPreset = presets.some(([v]) => v === value);

  const close = () => {
    setOpen(false);
    toggleRef.current?.focus();
  };

  return (
    <div className="grid gap-2">
      <Row title={title}>
        <div className="flex max-w-[calc(100%-4rem)] flex-wrap items-center justify-end gap-1.5">
          <Segmented
            label={title}
            testid={testid}
            fitContent
            value={value}
            options={presets}
            onChange={(next) => {
              onChange(next);
              if (open) setOpen(false);
            }}
          />
          <Button
            ref={toggleRef}
            type="button"
            size="sm"
            variant="outline"
            aria-expanded={open}
            data-testid={`${testid}-installed`}
            className={`h-7 max-w-44 gap-1 rounded-md px-2 text-sm ${!isPreset ? "border-ring bg-selected text-foreground" : "text-muted-foreground"}`}
            onClick={() => setOpen((was) => !was)}
          >
            <span className="truncate">{isPreset ? "Installed" : value}</span>
            {open ? <ChevronUpIcon className="size-3 shrink-0" /> : <ChevronDownIcon className="size-3 shrink-0" />}
          </Button>
        </div>
      </Row>
      {open && (
        <FontPicker
          app={app}
          title={title}
          kind={kind}
          testid={testid}
          value={value}
          fonts={fonts}
          onPick={(family) => {
            onChange(family);
            close();
          }}
          onClose={close}
        />
      )}
    </div>
  );
}
