"""PR reviews use the repository-bound automated checkout, never a generic branch."""

from test_bridge_fixtures import DispatchCase, make_pr


class FlowPrTests(DispatchCase):
    def test_review_uses_repository_bound_checkout(self) -> None:
        self.store.set_meta("github_seeded", "1")
        self.github.prs = [make_pr(17, "abc")]
        self.b.run_github_poll_once(1000)
        self.b.pump_dispatch_queue_once(1060)
        self.assertEqual(self.swarm.started[0]["place"], {
            "kind": "flow-pr", "number": 17, "repo": "acme/demo",
        })

    def test_mismatched_repository_or_invalid_number_cannot_launch(self) -> None:
        self.store.set_meta("github_seeded", "1")
        other = make_pr(17, "abc")
        other["url"] = "https://github.com/other/repo/pull/17"
        self.github.prs = [other, make_pr(0, "bad")]
        self.b.run_github_poll_once(1000)
        self.b.pump_dispatch_queue_once(1060)
        self.assertEqual(self.swarm.started, [])
