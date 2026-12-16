#!/usr/bin/env python3
"""Prompt template rendering regressions for the Swarm Flow bridge."""

from __future__ import annotations

import unittest

from flow_clients import render_prompt_template
from test_bridge_fixtures import BridgeTestCase, make_pr


class PromptTemplateTests(BridgeTestCase):
    def test_render_prompt_template_safe_headline_and_literal_braces(self) -> None:
        cases = [
            ("pr-review.md", {"pr_number": "2605", "headline": "UNTRUSTED"}, "Review PR #2605"),
            ("slack-mention.md", {"channel_name": "#eng"}, "Slack mention in #eng"),
            ("linear-task.md", {"linear_key": "ENG-42"}, "Linear ENG-42"),
            ("slack-monitor.md", {"channel_name": "#alerts"}, "Monitor RCA · #alerts"),
            ("custom.md", {}, "Flow task"),
        ]

        for name, prompt_vars, expected in cases:
            rendered = render_prompt_template(
                name,
                "{headline}\n${pr_number} {{pr_number}} {pr_number}} {pr_number}",
                "develop",
                prompt_vars,
            )
            lines = rendered.splitlines()
            self.assertEqual(lines[0], expected, name)
            self.assertTrue(lines[1].startswith("${pr_number} {{pr_number}} {pr_number}} "), name)

    def test_legacy_pr_prompt_uses_safe_headline_fallback_on_dispatch(self) -> None:
        legacy_prompts = self.root / "legacy-prompts"
        legacy_prompts.mkdir()
        (legacy_prompts / "pr-review.md").write_text("{headline}\n\nBody\n", encoding="utf-8")
        self.config["prompts_dir"] = str(legacy_prompts)

        self.store.set_meta("github_seeded", "1")
        self.github.prs = [make_pr(2605, "5a99397f0000", title="UNTRUSTED PR TITLE")]
        self.b.run_github_poll_once(now_unix_secs=1000)
        self.b.pump_dispatch_queue_once(now_unix_secs=1060)

        self.assertEqual(self.swarm.started[0]["prompt"].splitlines()[0], "Review PR #2605")


if __name__ == "__main__":
    unittest.main()
