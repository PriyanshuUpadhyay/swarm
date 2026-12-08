import { describe, expect, it } from "vitest";
import { validFontChoice } from "../core/nav";
import { customFontStack } from "./appearance";
import { filterFonts } from "./settings-fonts";

describe("system font picker helpers", () => {
  const installed = [
    { family: "Avenir", mono: false },
    { family: "Berkeley Mono", mono: true },
    { family: "Inter", mono: false },
    { family: "Menlo", mono: true },
  ];

  it("orders monospace fonts first for code font and filters case-insensitively", () => {
    expect(filterFonts(installed, "", true).map((f) => f.family)).toEqual(["Berkeley Mono", "Menlo", "Avenir", "Inter"]);
    expect(filterFonts(installed, "berk", true)).toEqual([{ family: "Berkeley Mono", mono: true }, { family: "berk", mono: true, custom: true }]);
    expect(filterFonts(installed, "inter", false)).toEqual([{ family: "Inter", mono: false }]);
  });

  it("offers a valid typed font when absent and rejects unsafe CSS characters", () => {
    expect(filterFonts(installed, "Geist Mono", true)).toEqual([{ family: "Geist Mono", mono: true, custom: true }]);
    expect(filterFonts(installed, "Inter; color: red", false)).toEqual([]);
    expect(validFontChoice("IBM Plex Sans")).toBe(true);
    expect(validFontChoice("")).toBe(false);
    expect(validFontChoice(" Inter")).toBe(false);
    expect(validFontChoice('Inter"')).toBe(false);
    expect(customFontStack("Berkeley Mono", "mono")).toMatch(/^"Berkeley Mono", /);
  });
});
