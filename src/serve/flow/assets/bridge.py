#!/usr/bin/env python3
"""Local Composio + GitHub -> Swarm direct bridge entrypoint."""

from __future__ import annotations

import json
import logging
import os
import pathlib
import signal
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any

from flow_clients import (
    ComposioClient,
    GitHubClient,
    SwarmClient,
    extract_trigger_envelope,
    read_keychain,
    verify_composio_signature,
)
from flow_delivery import (
    poll_completions_once as _poll_completions_once,
    resolve_starting_chats_once as _resolve_starting_chats_once,
)
from flow_intake import (
    handle_linear_issue as _handle_linear_issue,
    handle_slack_mention as _handle_slack_mention,
    run_github_poll_once as _run_github_poll_once,
    run_linear_poll_once as _run_linear_poll_once,
)
from flow_store import Store

MAX_BODY_BYTES = 1024 * 1024

logging.basicConfig(
    level=logging.INFO,
    format="%(asctime)s %(levelname)s %(message)s",
)
LOG = logging.getLogger("flow-composio-bridge")


class Bridge:
    def __init__(
        self,
        config: dict[str, Any],
        store: Store,
        swarm: SwarmClient,
        composio: ComposioClient,
        github: GitHubClient,
        webhook_secret: str,
    ) -> None:
        self.config = config
        self.store = store
        self.swarm = swarm
        self.composio = composio
        self.github = github
        self.webhook_secret = webhook_secret
        self._ingest_lock = threading.Lock()

    def is_paused(self) -> bool:
        pause_file = self.config.get("pause_file")
        return bool(pause_file and pathlib.Path(pause_file).exists())

    def _load_prompt_template(self, filename: str) -> str:
        prompts_dir = pathlib.Path(
            self.config.get("prompts_dir")
            or pathlib.Path(__file__).resolve().parent / "prompts"
        )
        return (prompts_dir / filename).read_text(encoding="utf-8")

    def _swarm_role(self, source: str) -> str:
        roles = (self.config.get("swarm") or {}).get("roles") or {}
        return str(roles.get(source) or "chat")

    def _project_cwd(self) -> str:
        cwd = str((self.config.get("swarm") or {}).get("project_cwd") or "").strip()
        if not cwd:
            raise RuntimeError("swarm.project_cwd is not configured")
        return cwd

    def _repo(self) -> str:
        return str((self.config.get("github") or {}).get("repo") or "").strip()

    def _repo_name(self) -> str:
        repo = self._repo()
        return repo.rsplit("/", 1)[-1] if repo else pathlib.Path(self._project_cwd()).name

    def _base_branch(self) -> str:
        return str((self.config.get("github") or {}).get("base_branch") or "main").strip()

    def _owner_label(self) -> str:
        names = (self.config.get("slack") or {}).get("mention_names") or []
        for name in names:
            cleaned = str(name).strip()
            if cleaned:
                return cleaned
        gh_user = str((self.config.get("github") or {}).get("username") or "").strip()
        return gh_user or "the owner"

    def handle_webhook_request(
        self, headers: dict[str, str], raw_body: bytes, now_unix_secs: float | None = None
    ) -> tuple[int, dict[str, Any]]:
        if not self.webhook_secret:
            return 503, {"error": "webhook secret not configured"}

        lower = {k.lower(): v for k, v in headers.items()}
        ok = verify_composio_signature(
            secret=self.webhook_secret,
            webhook_id=lower.get("webhook-id", ""),
            webhook_timestamp=lower.get("webhook-timestamp", ""),
            webhook_signature=lower.get("webhook-signature", ""),
            raw_body=raw_body,
            now_unix_secs=now_unix_secs,
        )
        if not ok:
            return 401, {"error": "invalid webhook signature"}

        try:
            body = json.loads(raw_body.decode("utf-8"))
        except Exception:
            return 400, {"error": "invalid JSON"}
        if not isinstance(body, dict):
            return 400, {"error": "JSON body must be an object"}

        slug, data, event_id = extract_trigger_envelope(body)
        webhook_id = lower.get("webhook-id", "") or event_id or ""
        return 200, self.process_trigger(slug, data, delivery_id=webhook_id)

    def process_trigger(
        self, slug: str, data: dict[str, Any], delivery_id: str = ""
    ) -> dict[str, Any]:
        with self._ingest_lock:
            if "SLACK_CHANNEL_MESSAGE" in slug or slug == "SLACK_RECEIVE_MESSAGE":
                return _handle_slack_mention(self, data, delivery_id=delivery_id)
            if "SLACK_DIRECT_MESSAGE" in slug:
                return {"status": "filtered", "reason": "self-DM trigger disabled"}
            if "LINEAR" in slug:
                return _handle_linear_issue(self, data, delivery_id=delivery_id)
            return {"status": "ignored", "reason": f"unknown trigger {slug}"}

    def run_linear_poll_once(self) -> int:
        return _run_linear_poll_once(self)

    def run_github_poll_once(self) -> int:
        return _run_github_poll_once(self)

    def resolve_starting_chats_once(self, now_unix_secs: float | None = None) -> int:
        return _resolve_starting_chats_once(self, now_unix_secs=now_unix_secs)

    def poll_completions_once(self, now_unix_secs: float | None = None) -> int:
        return _poll_completions_once(self, now_unix_secs=now_unix_secs)


def make_handler(bridge: Bridge) -> type[BaseHTTPRequestHandler]:
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, fmt: str, *args: Any) -> None:
            LOG.info("http %s " + fmt, self.address_string(), *args)

        def _send_json(self, status: int, payload: dict[str, Any]) -> None:
            encoded = json.dumps(payload).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(encoded)))
            self.end_headers()
            self.wfile.write(encoded)

        def do_GET(self) -> None:
            if self.path == "/health":
                self._send_json(200, {"ok": True, "mode": "swarm", "paused": bridge.is_paused()})
                return
            self._send_json(404, {"error": "not found"})

        def do_POST(self) -> None:
            if self.path != "/hook":
                self._send_json(404, {"error": "not found"})
                return
            try:
                length = int(self.headers.get("Content-Length") or "0")
            except ValueError:
                self._send_json(400, {"error": "bad content-length"})
                return
            if length < 0 or length > MAX_BODY_BYTES:
                self._send_json(413, {"error": "payload too large"})
                return
            raw_body = self.rfile.read(length)
            status, body = bridge.handle_webhook_request(dict(self.headers.items()), raw_body)
            self._send_json(status, body)

    return Handler


def main() -> int:
    config_path = pathlib.Path(
        sys.argv[1] if len(sys.argv) > 1 else pathlib.Path(__file__).resolve().parent / "config.json"
    )
    config = json.loads(config_path.read_text(encoding="utf-8"))
    store = Store(config_path.parent / "state.sqlite")
    store.ensure_initial_watermarks()

    webhook_secret = os.environ.get("COMPOSIO_WEBHOOK_SECRET") or read_keychain(
        config["webhook_secret_keychain_service"]
    )
    if not webhook_secret:
        LOG.error("missing webhook secret in Keychain; refusing to start")
        return 1

    swarm_cfg = config.get("swarm") or {}
    swarm = SwarmClient(
        base_url=swarm_cfg.get("api_url", "http://127.0.0.1:4747"),
        token_path=swarm_cfg.get("token_path", str(pathlib.Path.home() / ".swarm" / "ui-token")),
        start_timeout_secs=int(swarm_cfg.get("start_timeout_secs", 90)),
    )
    composio = ComposioClient(config.get("composio_bin", "composio"))
    gh_cfg = config.get("github") or {}
    github = GitHubClient(
        gh_bin=config.get("gh_bin", "/opt/homebrew/bin/gh"),
        repo=gh_cfg.get("repo", ""),
        base_branch=gh_cfg.get("base_branch", "main"),
    )
    bridge = Bridge(config, store, swarm, composio, github, webhook_secret)
    stop_event = threading.Event()

    def loop(fn: Any, interval: int, initial_delay: int = 0) -> None:
        if initial_delay and stop_event.wait(initial_delay):
            return
        if initial_delay:
            fn()
        while not stop_event.wait(interval):
            fn()

    threading.Thread(
        target=loop,
        args=(bridge.poll_completions_once, max(10, int(config.get("watcher_interval_secs", 20)))),
        daemon=True,
    ).start()
    threading.Thread(
        target=loop,
        args=(bridge.run_linear_poll_once, max(30, int(config.get("linear_poll_interval_secs", 60))), 15),
        daemon=True,
    ).start()
    threading.Thread(
        target=loop,
        args=(bridge.run_github_poll_once, max(30, int(config.get("github_poll_interval_secs", 60))), 5),
        daemon=True,
    ).start()

    host = config.get("listen_host", "127.0.0.1")
    port = int(config.get("listen_port", 39015))
    server = ThreadingHTTPServer((host, port), make_handler(bridge))

    def _shutdown(_signum: int, _frame: Any) -> None:
        stop_event.set()
        threading.Thread(target=server.shutdown, daemon=True).start()

    signal.signal(signal.SIGTERM, _shutdown)
    signal.signal(signal.SIGINT, _shutdown)
    LOG.info("flow-composio-bridge (swarm mode) listening on http://%s:%s", host, port)
    try:
        server.serve_forever()
    finally:
        server.server_close()
        store.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
