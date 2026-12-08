import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { TodoPanel } from "./changes-panel";

it("shows open items before done ones and a done reason as literal text", () => {
  const items = [
    { id: 1, side: "you" as const, text: "Merge the PR", by: "chair", date: "2026-12-01", done: true, closeBy: "owner", closeDate: "2026-12-02", reason: "<b>x</b>" },
    { id: 2, side: "you" as const, text: "Read the ADR", by: "chair", date: "2026-12-03", done: false },
  ];
  const html = renderToStaticMarkup(createElement(TodoPanel, { todo: { state: "ready", data: { items } } }));
  expect(html).toContain("closed by owner, 2026-12-02: &lt;b&gt;x&lt;/b&gt;");
  expect(html).not.toContain("<b>x</b>");
  expect(html.indexOf("Read the ADR")).toBeLessThan(html.indexOf("Merge the PR"));
  expect(html).toContain("· 1 open");
  expect(html).toContain('aria-label="Open"');
  expect(html).not.toContain('aria-label="ended"');
});
