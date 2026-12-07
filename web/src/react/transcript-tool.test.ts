import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { AgentLive, StatusGlyph } from "./transcript-tool";

describe("a waiting tool's mark", () => {
  it("moves while the agent works and stays unlit when it does not", () => {
    const mark = (live: boolean) => renderToStaticMarkup(createElement(AgentLive.Provider, { value: live }, createElement(StatusGlyph, { state: "waiting" })));
    expect(mark(true)).toContain(`data-form="working"`);
    expect(mark(false)).toContain(`data-form="unlit"`);
  });
});
