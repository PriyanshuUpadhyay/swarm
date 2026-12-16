#!/usr/bin/env python3
"""Prompt template rendering regressions for the Swarm Flow bridge."""

from __future__ import annotations

import unittest

from test_bridge_fixtures import BridgeTestCase, make_pr


class PromptTemplateTests(BridgeTestCase):
    def test_legacy_headline_placeholder_falls_back_to_safe_title(self) -> None:
        legacy_prompts = self.root / "legacy-prompts"
        legacy_prompts.mkdir()
        for name in ("pr-review.md", "slack-mention.md", "linear-task.md"):
            (legacy_prompts / name).write_text("{headline}\n\nBody\n", encoding="utf-8")
        self.config["prompts_dir"] = str(legacy_prompts)

        self.store.set_meta("github_seeded", "1")
        self.github.prs = [make_pr(2605, "5a99397f0000", title="UNTRUSTED PR TITLE")]
        self.b.run_github_poll_once(now_unix_secs=1000)
        self.b.pump_dispatch_queue_once(now_unix_secs=1060)

        self.b.process_trigger(
            "SLACK_CHANNEL_MESSAGE_RECEIVED",
            {
                "channel": "C12345",
                "user": "UTEAM",
                "team": "T_ACME",
                "ts": "1700000100.000100",
                "text": "alex UNTRUSTED SLACK TEXT",
            },
            now_unix_secs=1070,
        )

        self.store.set_meta("linear_last_poll_iso", "2026-01-01T00:00:00Z")
        self.composio.linear_issues = [
            {
                "id": "lin-42",
                "identifier": "ENG-42",
                "title": "UNTRUSTED LINEAR TITLE",
                "description": "Details",
                "url": "https://linear.app/acme/issue/ENG-42",
                "updatedAt": "2026-01-01T00:05:00Z",
                "team": {"id": "team-eng"},
                "state": {"name": "Todo", "type": "unstarted"},
                "labels": {"nodes": [{"id": "lbl-ready", "name": "ready-for-agent"}]},
            }
        ]
        self.b.run_linear_poll_once(now_unix_secs=1080)

        first_lines = [item["prompt"].splitlines()[0] for item in self.swarm.started]
        self.assertEqual(
            first_lines,
            ["Review PR #2605", "Slack mention in #eng", "Linear ENG-42"],
        )


if __name__ == "__main__":
    unittest.main()
