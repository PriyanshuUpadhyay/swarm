// The owner's appearance choices: the theme, the UI font and the code font. Each is a `prefs` key in
// choices.json (S5) and an attribute on <html> (`data-theme`, `data-font-sans`, `data-font-mono`);
// The default choice removes the attribute, so the CSS default applies: "system" for the theme (dark is the
// CSS default; "system" follows prefers-color-scheme) and "swarm" for the fonts (the design faces). This browser keeps a copy so the first paint is right.
// Zoom is not here: Swarm.app owns it (View › Zoom In), and a browser tab uses the browser's zoom.

import { useSyncExternalStore } from "react";
import { createStore } from "../core/store";
import type { App } from "../core/app";
import { store } from "./store";

type Key = "theme" | "fontSans" | "fontMono";

function ownerChoice<T extends string>(key: Key, values: readonly T[], fallback: T) {
  const storeKey = `swarm.${key}`;
  const known = (v: unknown): v is T => values.includes(v as T);
  const saved = store.getItem(storeKey);
  const choice = createStore(known(saved) ? saved : fallback);

  const apply = (value = choice.state) => {
    const root = document.documentElement;
    if (value === fallback) delete root.dataset[key];
    else root.dataset[key] = value;
  };
  const set = (value: T) => {
    store.setItem(storeKey, value);
    apply(value);
    choice.set(value);
  };

  return {
    apply,
    /** Shows the choice now and saves it as the owner's; a refused write puts the old one back. */
    choose(app: App, value: T) {
      const before = choice.state;
      set(value);
      void app.settings.setPref(key, value).then((ok) => ok || set(before));
    },
    /** Follows `prefs[key]` when another window changes it. Only a changed value applies, so a tree
     *  read that started before a local choice does not undo it. An absent or unknown value is
     *  the default, so this browser's copy never outlives the owner's record. */
    follow(app: App) {
      let seen: T | undefined;
      const off = app.subscribe(() => {
        const tree = app.state.tree;
        if (!tree) return;
        const saved = tree.prefs?.[key];
        const value = known(saved) ? saved : fallback;
        if (value === seen) return;
        seen = value;
        if (value !== choice.state) set(value);
      });
      return off;
    },
    useChoice: () => useSyncExternalStore(choice.subscribe, () => choice.state),
  };
}

const THEME = ["system", "light", "dark"] as const;
export type Theme = (typeof THEME)[number];
const FONT_SANS = ["swarm", "system", "helvetica", "avenir"] as const;
const FONT_MONO = ["swarm", "system", "menlo", "monaco"] as const;
export type FontSans = (typeof FONT_SANS)[number];
export type FontMono = (typeof FONT_MONO)[number];

const theme = ownerChoice<Theme>("theme", THEME, "system");
export const fontSans = ownerChoice<FontSans>("fontSans", FONT_SANS, "swarm");
export const fontMono = ownerChoice<FontMono>("fontMono", FONT_MONO, "swarm");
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
