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

        # A direct call may supply both identifiers.
        pr_spawn = flow_ctl.spawn_chat(
            self.config, self.store, self.swarm, source="github_pr",
            item_key="github_pr:2505", title="Review PR #2505: Add rate limiter",
            role="chat", prompt_text="Review PR #2505", source_url="https://github.com/acme/demo/pull/2505",
            pr_number=2505, head_oid="cccc2222dddd",
        )
        self.assertEqual(pr_spawn["action"], "spawned")
        self.assertEqual(
            self.swarm.started[-1]["place"], {"kind": "flow-pr", "number": 2505, "repo": "acme/demo"}
        )

        # The intake URL identifies the repository even when --source-url and --pr are omitted.
        self.assertEqual(self.b.run_github_poll_once(), 0)
        self.github.prs = [{
            "number": 2506, "url": "https://github.com/Acme/Demo/pull/2506", "headRefOid": "dd33",
        }]
        self.assertEqual(self.b.run_github_poll_once(), 1)
        pr_spawn_inferred = flow_ctl.spawn_chat(
            self.config, self.store, self.swarm, source="github_pr",
            item_key="github_pr:2506", title="Review PR #2506",
            role="chat", prompt_text="Review PR #2506",
        )
        self.assertEqual(pr_spawn_inferred["action"], "spawned")
        self.assertEqual(
            self.swarm.started[-1]["place"], {"kind": "flow-pr", "number": 2506, "repo": "acme/demo"}
        )
        self.assertEqual(self.store.get_thread("github_pr:2506")["github_pr_number"], 2506)

    def test_repeated_spawn_fills_in_the_thread_pr_number(self) -> None:
        key = "github_pr:7"
        self.store.save_thread(item_key=key, source="github_pr", swarm_session_id="prior")
        self.assertIsNone(self.store.get_thread(key)["github_pr_number"])

        flow_ctl.spawn_chat(
            self.config, self.store, self.swarm, source="github_pr", item_key=key,
            title="Review", role="chat", prompt_text="Review",
        )
        self.assertEqual(self.store.get_thread(key)["github_pr_number"], 7)

    def test_direct_respawn_cannot_reuse_another_repository_thread(self) -> None:
        args = dict(source="github_pr", item_key="github_pr:7", title="Review", role="chat", prompt_text="Review")
        flow_ctl.spawn_chat(self.config, self.store, self.swarm, **args)
        self.assertEqual(self.store.get_thread("github_pr:7")["source_url"], "https://github.com/acme/demo/pull/7")

        self.config["github"]["repo"] = "other/project"
        with self.assertRaises(ValueError):
            flow_ctl.spawn_chat(self.config, self.store, self.swarm, **args)
        self.assertEqual(len(self.swarm.started), 1)

    def test_queued_pr_cannot_move_to_another_repository(self) -> None:
        self.assertEqual(self.b.run_github_poll_once(), 0)
        original = "https://github.com/acme/demo/pull/7"
        self.github.prs = [{"number": 7, "url": original, "headRefOid": "aaaa1111bbbb"}]
        self.assertEqual(self.b.run_github_poll_once(), 1)
        starts = len(self.swarm.started)

        self.config["github"]["repo"] = "other/demo"
        self.config["swarm"]["project_cwd"] = "/tmp/work/other/wt/main"
        for url in ["", original, "https://github.com/other/demo/pull/7"]:
            with self.subTest(url=url), self.assertRaises(ValueError):
                flow_ctl.spawn_chat(
                    self.config, self.store, self.swarm, source="github_pr", item_key="github_pr:7",
                    title="Review", role="chat", prompt_text="Review", source_url=url,
                )

        # A newer event for the same number cannot erase the old event's identity.
        self.github.prs = [{"number": 7, "url": "https://github.com/other/demo/pull/7", "headRefOid": "bb22"}]
        self.assertEqual(self.b.run_github_poll_once(), 1)
        with self.assertRaises(ValueError):
            flow_ctl.spawn_chat(
                self.config, self.store, self.swarm, source="github_pr", item_key="github_pr:7",
                title="Review", role="chat", prompt_text="Review",
            )
        self.assertEqual(len(self.swarm.started), starts)
        self.assertIsNone(self.store.get_thread("github_pr:7"))

    def test_invalid_pr_never_starts_a_chat(self) -> None:
        self.store.enqueue_lead_event(
            event_key="github_pr:9:old", source="github_pr", item_key="github_pr:9",
            title="Review", payload="- PR: #9\n- URL: \n",
        )

        for item, repo, number, url in [
            ("github_pr:bad", "acme/demo", None, ""),
            ("github_pr:7", " ", None, ""),
            ("github_pr:7", "acme/demo", 8, ""),
            ("github_pr:7", "acme/demo", 7, "https://github.com/other/demo/pull/7"),
            ("github_pr:7", "acme/demo", 7, "https://github.com/acme/demo/pull/8"),
            ("github_pr:9", "acme/demo", 9, "https://github.com/acme/demo/pull/9"),
        ]:
            with self.subTest(item=item, repo=repo, number=number, url=url):
                self.config["github"]["repo"] = repo

                with self.assertRaises(ValueError):
                    flow_ctl.spawn_chat(
                        self.config, self.store, self.swarm, source="github_pr", item_key=item,
                        title="Review", role="chat", prompt_text="Review", pr_number=number, source_url=url,
                    )
                self.assertEqual(self.swarm.started, [])
                self.assertIsNone(self.store.get_thread(item))


if __name__ == "__main__":
    unittest.main()
