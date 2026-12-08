// The owner's appearance choices: the theme, the UI font and the code font. Each is a `prefs` key in
// choices.json (S5) and an attribute on <html> (`data-theme`, `data-font-sans`, `data-font-mono`),
// plus an inline CSS variable (`--ui-font`, `--code-font`) when the owner picks an installed system
// font outside the four built-in presets. The default choice removes the attribute and inline variable,
// so the CSS default applies: "system" for the theme and "swarm" for the fonts. This browser keeps a
// copy so the first paint is right.
// Zoom is not here: Swarm.app owns it (View › Zoom In), and a browser tab uses the browser's zoom.

import { readStore, writeStore } from "../core/app-types";
import { useSyncExternalStore } from "react";
import { THEME, FONT_SANS, FONT_MONO, validFontChoice, type Theme, type FontSans, type FontMono } from "../core/nav";
import { createStore } from "../core/store";
import type { App } from "../core/app";

type Key = "theme" | "fontSans" | "fontMono";
type FontKind = "sans" | "mono";

const FALLBACK_STACK: Record<FontKind, string> = {
  sans: '-apple-system, BlinkMacSystemFont, "SF Pro Text", system-ui, "Segoe UI", sans-serif',
  mono: '"SF Mono", ui-monospace, Menlo, Monaco, monospace',
};

const FONT_VAR: Record<FontKind, string> = {
  sans: "--ui-font",
  mono: "--code-font",
};

/** Quotes an installed font family name safely before the platform fallback stack. */
export function customFontStack(family: string, kind: FontKind): string {
  return `${JSON.stringify(family)}, ${FALLBACK_STACK[kind]}`;
}

function ownerChoice<T extends string>(
  key: Key,
  known: (v: unknown) => v is T,
  fallback: T,
  applyRoot: (root: HTMLElement, value: T) => void,
) {
  const storeKey = `swarm.${key}`;
  const saved = readStore(storeKey);
  const choice = createStore(known(saved) ? saved : fallback);

  const apply = (value = choice.state) => {
    applyRoot(document.documentElement, value);
  };
  const set = (value: T) => {
    writeStore(storeKey, value);
    apply(value);
    choice.set(value);
  };

  return {
    apply,
    /** Shows the choice now and saves it as the owner's; a refused write puts the old one back. */
    choose: (app: App, value: T) => {
      const before = choice.state;
      set(value);
      void app.settings.setPref(key, value).then((ok) => ok || set(before));
    },
    /** Follows `prefs[key]` when another window changes it. Only a changed value applies, so a tree
     *  read that started before a local choice does not undo it. An absent or unknown value is
     *  the default, so this browser's copy never outlives the owner's record. */
    follow(app: App) {
      let seen: T | undefined;
      return app.subscribe(() => {
        const tree = app.state.tree;
        if (!tree) return;
        const savedPref = tree.prefs[key];
        const value = known(savedPref) ? savedPref : fallback;
        if (value === seen) return;
        seen = value;
        if (value !== choice.state) set(value);
      });
    },
    useChoice: () => useSyncExternalStore(choice.subscribe, () => choice.state),
  };
}

function setDataAttr(root: HTMLElement, key: Key, value: string | null) {
  if (value === null) root.removeAttribute(`data-${key.replace(/[A-Z]/g, (m) => `-${m.toLowerCase()}`)}`);
  else root.dataset[key] = value;
}

function applyFont(key: "fontSans" | "fontMono", presets: readonly string[], kind: FontKind) {
  const cssVar = FONT_VAR[kind];
  return (root: HTMLElement, value: string) => {
    if (presets.includes(value)) {
      root.style.removeProperty(cssVar);
      setDataAttr(root, key, value === "swarm" ? null : value);
    } else {
      setDataAttr(root, key, null);
      root.style.setProperty(cssVar, customFontStack(value, kind));
    }
  };
}

const isTheme = (v: unknown): v is Theme => typeof v === "string" && THEME.some((t) => t === v);

const theme = ownerChoice<Theme>("theme", isTheme, "system", (root, value) => {
  setDataAttr(root, "theme", value === "system" ? null : value);
});
export const fontSans = ownerChoice<FontSans>("fontSans", validFontChoice, "swarm", applyFont("fontSans", FONT_SANS, "sans"));
export const fontMono = ownerChoice<FontMono>("fontMono", validFontChoice, "swarm", applyFont("fontMono", FONT_MONO, "mono"));
const ALL = [theme, fontSans, fontMono];

export const chooseTheme = theme.choose;
export const useTheme = theme.useChoice;

export function applyAppearance() {
  for (const c of ALL) c.apply();
}

export function followAppearance(app: App) {
  const offs = ALL.map((c) => c.follow(app));
  return () => offs.forEach((off) => off());
}
