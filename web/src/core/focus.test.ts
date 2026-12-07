import { describe, expect, it } from "vitest";
import { isComposing } from "./focus";

describe("isComposing", () => {
  it("counts the Safari Enter that ends an IME composition (keyCode 229, isComposing false)", () => {
    expect(isComposing({ isComposing: false, keyCode: 229 })).toBe(true);
    expect(isComposing({ isComposing: false, keyCode: 13 })).toBe(false);
  });
});
