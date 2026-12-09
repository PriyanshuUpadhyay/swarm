import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { FlowPaperclipFrame } from "./flow-paperclip";

const noop = () => {};

it("renders the Paperclip iframe for ok and refused loopback origins and guards down or external URLs", () => {
  const ok = renderToStaticMarkup(createElement(FlowPaperclipFrame, {
    baseUrl: "http://127.0.0.1:3100", targetUrl: "http://127.0.0.1:3100/EX/issues/EX-7",
    state: "ok", onResetTarget: noop, onOpenSetup: noop,
  }));
  expect(ok).toContain('<iframe title="Paperclip" src="http://127.0.0.1:3100/EX/issues/EX-7"');
  expect(ok).toContain("Home");

  const auth = renderToStaticMarkup(createElement(FlowPaperclipFrame, {
    baseUrl: "http://127.0.0.1:3100", targetUrl: null,
    state: "refused", onResetTarget: noop, onOpenSetup: noop,
  }));
  expect(auth).toContain('<iframe title="Paperclip" src="http://127.0.0.1:3100/"');
  expect(auth).toContain("Sign in below");

  const down = renderToStaticMarkup(createElement(FlowPaperclipFrame, {
    baseUrl: "http://127.0.0.1:3100", targetUrl: null,
    state: "down", onResetTarget: noop, onOpenSetup: noop,
  }));
  expect(down).not.toContain("<iframe");
  expect(down).toContain("Load anyway");

  const external = renderToStaticMarkup(createElement(FlowPaperclipFrame, {
    baseUrl: "https://example.com", targetUrl: null,
    state: "ok", onResetTarget: noop, onOpenSetup: noop,
  }));
  expect(external).not.toContain("<iframe");
  expect(external).toContain("Paperclip address is not set up yet");
});
