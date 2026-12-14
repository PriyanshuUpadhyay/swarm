#!/usr/bin/env python3
"""Tests for Flow PR placement and chat branch listing."""

from __future__ import annotations

import unittest

import flow_ctl
import test_bridge


class FlowPrTests(unittest.TestCase):
    # Reuse the bridge fixture without inheriting its test methods.
    setUp = test_bridge.BridgeSwarmTests.setUp
    tearDown = test_bridge.BridgeSwarmTests.tearDown

    def test_list_chats_includes_workspace_branch(self) -> None:
        self.swarm.tree = {
            "workspaces": {
                "/tmp/work/demo/wt/rev": {"branch": "feat/pr-2443"},
            },
            "chats": [
                {
                    "title": "/swarm:code-review this pr https://github.com/acme/demo/pull/2443",
                    "status": "working",
                    "archived": False,
                    "age": "2m",
                    "fields": [{"text": "#2443"}],
                    "selection": {"workspace": "/tmp/work/demo/wt/rev", "chat": "manual-2443"},
                }
            ],
        }
        self.swarm.snapshot = {
            "sessions": [{"id": "manual-2443", "workspace": "/tmp/work/demo/wt/rev"}],
            "agents": {"manual-2443": [{"id": "orchestrator", "alive": True, "state": "working"}]},
        }

        listed = flow_ctl.list_chats(self.store, self.swarm)
        self.assertEqual(listed["chats"][0]["branch"], "feat/pr-2443")

    def test_spawn_chat_uses_pr_place_or_new_workspace(self) -> None:
        flow_ctl.spawn_chat(
            self.config, self.store, self.swarm, source="slack_mention",
            item_key="slack_mention:C1:1:1", title="Slack #eng: fix retry",
            role="chat", prompt_text="Fix retry bug", source_url="https://acme.slack.com/archives/C1/p1",
        )
        self.assertEqual(self.swarm.started[-1]["place"], {"kind": "new"})

        # GitHub PR reviewer chats use place={"kind": "pr", "number": N} so Swarm correlates with headRefName.
        pr_spawn = flow_ctl.spawn_chat(
            self.config, self.store, self.swarm, source="github_pr",
            item_key="github_pr:2505", title="Review PR #2505: Add rate limiter",
            role="chat", prompt_text="Review PR #2505", source_url="https://github.com/acme/demo/pull/2505",
            pr_number=2505, head_oid="cccc2222dddd",
        )
        self.assertEqual(pr_spawn["action"], "spawned")
        self.assertEqual(self.swarm.started[-1]["place"], {"kind": "pr", "number": 2505})

        # Even if --pr is omitted, github_pr:<N> item_key still resolves the PR place.
        pr_spawn_inferred = flow_ctl.spawn_chat(
            self.config, self.store, self.swarm, source="github_pr",
            item_key="github_pr:2506", title="Review PR #2506",
            role="chat", prompt_text="Review PR #2506",
        )
        self.assertEqual(pr_spawn_inferred["action"], "spawned")
        self.assertEqual(self.swarm.started[-1]["place"], {"kind": "pr", "number": 2506})
        self.assertEqual(self.store.get_thread("github_pr:2506")["github_pr_number"], 2506)


if __name__ == "__main__":
    unittest.main()
