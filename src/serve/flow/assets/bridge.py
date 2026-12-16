#!/usr/bin/env python3
"""Local Composio + GitHub -> Swarm direct bridge entrypoint."""

from __future__ import annotations

import hmac
import json
import logging
import os
import pathlib
import secrets
import shutil
import signal
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any

from flow_links import workspace_id
from flow_clients import (
    ComposioClient,
    SwarmClient,
    extract_trigger_envelope,
    project_cwd_of,
    read_keychain,
    verify_composio_signature,
)
from flow_delivery import poll_completions_once as _poll_completions_once
from flow_github import (
    GitHubClient,
    resend_github_pr as _resend_github_pr,
    run_github_poll_once as _run_github_poll_once,
)
from flow_intake import (
    handle_linear_issue as _handle_linear_issue,
    handle_slack_mention as _handle_slack_mention,
    run_linear_poll_once as _run_linear_poll_once,
)
from flow_rules import pump_dispatch_queue_once as _pump_dispatch_queue_once
from flow_monitor import can_dispatch_monitor, run_monitor_poll_once as _run_monitor_poll_once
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
        config_path: pathlib.Path | None = None,
    ) -> None:
        self.config = config
        self.store = store
        self.swarm = swarm
        self.composio = composio
        self.github = github
        self.webhook_secret = webhook_secret

        self.ingest_lock = threading.RLock()
        self.original_workspace = store.bind_empty_workspace(workspace_id(self.project_cwd(), self.repo()))
        self.dispatch_lock = threading.Lock()
        self._pump_state_lock = threading.Lock()
        self._pump_active = False
        self._pump_again = False
        self.config_path = config_path
        self._pump_token_path = (config_path.parent if config_path else store.db_path.parent) / "pump-token"
        self._ensure_pump_token()
        self._config_mtime_ns = self._read_mtime_ns(config_path)
        self._failures: dict[str, int] = {}
        self.store.recover_stale_dispatching()

    @staticmethod
    def _read_mtime_ns(path: pathlib.Path | None) -> int | None:
        if path is None:
            return None
        try:
            return path.stat().st_mtime_ns
        except OSError:
            return None

    def reload_config_if_changed(self, *, lock_timeout: float | None = None) -> bool:
        """Reload live config edits; returns False only if lock_timeout expires."""
        if self.config_path is None:
            return True
        mtime = self._read_mtime_ns(self.config_path)
        if mtime is None or mtime == self._config_mtime_ns:
            return True

        try:
            updated = json.loads(self.config_path.read_text(encoding="utf-8"))
        except (OSError, ValueError) as exc:
            LOG.warning("config reload failed, keeping previous config: %s", exc)
            return True

        if lock_timeout is not None and lock_timeout <= 0:
            return False
        if not self.ingest_lock.acquire(timeout=-1 if lock_timeout is None else lock_timeout):
            return False

        try:
            if mtime == self._read_mtime_ns(self.config_path) and mtime != self._config_mtime_ns:
                self._apply_config(updated, mtime)
        finally:
            self.ingest_lock.release()
        return True

    def _apply_config(self, updated: dict[str, Any], mtime: int) -> None:
        self.config = updated
        self._config_mtime_ns = mtime
        swarm_cfg = updated.get("swarm") or {}
        if swarm_cfg.get("api_url"):
            self.swarm.base_url = str(swarm_cfg["api_url"]).rstrip("/")
        if swarm_cfg.get("token_path"):
            self.swarm.token_path = pathlib.Path(str(swarm_cfg["token_path"]))

        gh_cfg = updated.get("github") or {}
        self.github.repo = str(gh_cfg.get("repo") or "").strip()
        self.github.base_branch = str(gh_cfg.get("base_branch") or "").strip()
        if updated.get("gh_bin"):
            self.github.gh_bin = str(updated["gh_bin"])
        if updated.get("composio_bin"):
            self.composio.composio_bin = str(updated["composio_bin"])
        LOG.info("reloaded Flow config from %s", self.config_path)

    def record_failure(self, key: str) -> int:
        self._failures[key] = self._failures.get(key, 0) + 1
        return self._failures[key]

    def clear_failure(self, key: str) -> None:
        self._failures.pop(key, None)

    def is_paused(self, *, reload: bool = True) -> bool:
        if reload:
            self.reload_config_if_changed()
        pause_file = self.config.get("pause_file")
        return bool(pause_file and pathlib.Path(pause_file).exists())

    def prompts_dir(self) -> pathlib.Path:
        return pathlib.Path(
            self.config.get("prompts_dir")
            or pathlib.Path(__file__).resolve().parent / "prompts"
        )

    def load_prompt_template(self, filename: str) -> str:
        return (self.prompts_dir() / filename).read_text(encoding="utf-8")

    def swarm_role(self, source: str) -> str:
        roles = (self.config.get("swarm") or {}).get("roles") or {}
        return str(roles.get(source) or "chat")

    def delivery_scope(self, config: dict[str, Any] | None = None) -> str:
        cfg = self.config if config is None else config
        slack = cfg.get("slack") or {}
        repo = str((cfg.get("github") or {}).get("repo") or "").strip()
        return json.dumps([
            workspace_id(project_cwd_of(cfg), repo), slack.get("team_id"), slack.get("user_id"),
            slack.get("workspace_url"), slack.get("draft_dm_channel_id"),
        ])

    def dispatch_payload_json(self, payload: Any) -> str:
        """Serialize a dispatch payload with the active workspace and delivery scope."""
        return json.dumps(
            dict(
                payload,
                project_cwd=self.project_cwd(),
                repository=self.repo(),
                delivery_scope=self.delivery_scope(),
            ),
            ensure_ascii=False,
        )

    def scoped_key(self, key: str) -> str:
        scope = workspace_id(self.project_cwd(), self.repo())
        return key if scope == self.original_workspace else f"{key}@{scope}"

    def project_cwd(self) -> str:
        return project_cwd_of(self.config)

    def repo(self) -> str:
        return str((self.config.get("github") or {}).get("repo") or "").strip()

    def repo_name(self) -> str:
        repo = self.repo()
        return repo.rsplit("/", 1)[-1] if repo else pathlib.Path(self.project_cwd()).name

    def base_branch(self) -> str:
        return str((self.config.get("github") or {}).get("base_branch") or "main").strip()

    def owner_label(self) -> str:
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
        self.reload_config_if_changed()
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
        except (UnicodeDecodeError, ValueError):
            return 400, {"error": "invalid JSON"}
        if not isinstance(body, dict):
            return 400, {"error": "JSON body must be an object"}

        slug, data, event_id = extract_trigger_envelope(body)
        webhook_id = lower.get("webhook-id", "") or event_id or ""
        return 200, self.process_trigger(slug, data, delivery_id=webhook_id, now_unix_secs=now_unix_secs)

    def process_trigger(
        self,
        slug: str,
        data: dict[str, Any],
        delivery_id: str = "",
        now_unix_secs: float | None = None,
    ) -> dict[str, Any]:
        with self.ingest_lock:
            self.reload_config_if_changed()
            if "SLACK_CHANNEL_MESSAGE" in slug or slug == "SLACK_RECEIVE_MESSAGE":
                return _handle_slack_mention(self, data, now_unix_secs=now_unix_secs)
            if "SLACK_DIRECT_MESSAGE" in slug:
                return {"status": "filtered", "reason": "self-DM trigger disabled"}
            if "LINEAR" in slug:
                return _handle_linear_issue(self, data, delivery_id=delivery_id, now_unix_secs=now_unix_secs)
            return {"status": "ignored", "reason": f"unknown trigger {slug}"}

    def run_linear_poll_once(self, now_unix_secs: float | None = None) -> int:
        return _run_linear_poll_once(self, now_unix_secs=now_unix_secs)

    def run_github_poll_once(self, now_unix_secs: float | None = None) -> int:
        return _run_github_poll_once(self, now_unix_secs=now_unix_secs)

    def resend_github_pr(
        self,
        *,
        pr_number: int,
        item_key: str,
        event_key: str | None = None,
        now_unix_secs: float | None = None,
    ) -> tuple[int, dict[str, Any]]:
        return _resend_github_pr(
            self,
            pr_number=pr_number,
            item_key=item_key,
            event_key=event_key,
            now_unix_secs=now_unix_secs,
        )

    def can_dispatch_monitor(self, item_key: str, scope: str) -> bool:
        return can_dispatch_monitor(self, item_key, scope)

    def run_monitor_poll_once(self) -> int:
        return _run_monitor_poll_once(self)

    def poll_completions_once(self, now_unix_secs: float | None = None) -> int:
        return _poll_completions_once(self, now_unix_secs=now_unix_secs)

    def pump_dispatch_queue_once(self, now_unix_secs: float | None = None) -> int:
        return _pump_dispatch_queue_once(self, now_unix_secs=now_unix_secs)

    def _ensure_pump_token(self) -> None:
        try:
            if self._pump_token_path.is_file() and self._pump_token_path.read_text(encoding="utf-8").strip():
                return
        except OSError:
            pass

        self._pump_token_path.parent.mkdir(parents=True, exist_ok=True)
        token = secrets.token_hex(32)
        fd = os.open(str(self._pump_token_path), os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        try:
            os.write(fd, f"{token}\n".encode("utf-8"))
        finally:
            os.close(fd)

    def verify_pump_auth(self, auth_header: str) -> bool:
        try:
            expected = self._pump_token_path.read_text(encoding="utf-8").strip()
        except OSError:
            return False

        if not expected:
            return False
        return hmac.compare_digest(
            auth_header.strip().encode("utf-8"),
            f"Bearer {expected}".encode("utf-8"),
        )

    def _run_pump_loop(self) -> None:
        while True:
            try:
                self.pump_dispatch_queue_once()
            except Exception:
                LOG.exception("on-demand dispatch queue pump failed")

            with self._pump_state_lock:
                if self._pump_again:
                    self._pump_again = False
                    continue
                self._pump_active = False
                return

    def trigger_pump_async(self) -> None:
        """Start at most one background pump worker; coalesce concurrent /pump nudges."""
        with self._pump_state_lock:
            if self._pump_active:
                self._pump_again = True
                return
            self._pump_active = True
            self._pump_again = False

        threading.Thread(target=self._run_pump_loop, daemon=True).start()


def make_handler(bridge: Bridge) -> type[BaseHTTPRequestHandler]:
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, fmt: str, *args: Any) -> None:
            LOG.info("http %s " + fmt, self.address_string(), *args)

        def _send_json(self, status: int, payload: dict[str, Any]) -> None:
            encoded = json.dumps(payload).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(encoded)))
            if status == 503:
                self.send_header("Retry-After", "2")
            self.end_headers()
            self.wfile.write(encoded)

        def do_GET(self) -> None:
            if self.path == "/health":
                self._send_json(200, {"ok": True, "mode": "swarm", "paused": bridge.is_paused()})
                return
            self._send_json(404, {"error": "not found"})

        def _read_body(self) -> bytes | None:
            try:
                length = int(self.headers.get("Content-Length") or "0")
            except ValueError:
                self._send_json(400, {"error": "bad content-length"})
                return None

            if length < 0 or length > MAX_BODY_BYTES:
                self._send_json(413, {"error": "payload too large"})
                return None

            return self.rfile.read(length)

        def do_POST(self) -> None:
            if self.path in ("/pump", "/resend-pr"):
                if not bridge.verify_pump_auth(self.headers.get("Authorization") or ""):
                    self._send_json(401, {"error": "unauthorized"})
                    return

            if self.path == "/pump":
                if bridge.is_paused():
                    self._send_json(200, {"ok": True, "paused": True})
                    return
                bridge.trigger_pump_async()
                self._send_json(200, {"ok": True, "pumping": True})
                return

            if self.path == "/resend-pr":
                raw_body = self._read_body()
                if raw_body is None:
                    return

                try:
                    body = json.loads(raw_body.decode("utf-8"))
                except (UnicodeDecodeError, ValueError):
                    self._send_json(400, {"error": "invalid JSON"})
                    return
                if not isinstance(body, dict):
                    self._send_json(400, {"error": "JSON body must be an object"})
                    return

                pr_number = body.get("pr_number")
                item_key = body.get("item_key")
                event_key = body.get("event_key")
                if (
                    type(pr_number) is not int
                    or pr_number <= 0
                    or not isinstance(item_key, str)
                    or not item_key.strip()
                    or (event_key is not None and (not isinstance(event_key, str) or not event_key.strip()))
                ):
                    self._send_json(400, {"error": "Expected pr_number (int), item_key (str), and optional event_key."})
                    return

                try:
                    status, resp = bridge.resend_github_pr(
                        pr_number=pr_number,
                        item_key=item_key.strip(),
                        event_key=event_key.strip() if event_key is not None else None,
                    )
                except Exception:
                    LOG.exception("unhandled error in /resend-pr handler")
                    self._send_json(500, {"error": "internal_error"})
                    return

                self._send_json(status, resp)
                return

            if self.path != "/hook":
                self._send_json(404, {"error": "not found"})
                return

            raw_body = self._read_body()
            if raw_body is None:
                return
            try:
                status, body = bridge.handle_webhook_request(dict(self.headers.items()), raw_body)
            except Exception:
                LOG.exception("unhandled error in webhook handler")
                self._send_json(500, {"ok": False, "error": "internal_error"})
                return
            self._send_json(status, body)

    return Handler


def _start_poll_threads(bridge: Bridge, config: dict[str, Any], stop_event: threading.Event) -> None:
    def loop(name: str, fn: Any, interval: int, initial_delay: int = 0) -> None:
        if initial_delay and stop_event.wait(initial_delay):
            return
        if initial_delay:
            try:
                fn()
            except Exception:
                LOG.exception("poll loop %s failed on initial tick", name)
        while not stop_event.wait(interval):
            try:
                fn()
            except Exception:
                LOG.exception("poll loop %s failed", name)

    monitor_interval = int(config.get("monitor_poll_interval_secs") or config["linear_poll_interval_secs"])
    threads = [
        ("completions", bridge.poll_completions_once, max(10, int(config["watcher_interval_secs"])), 0),
        ("linear", bridge.run_linear_poll_once, max(30, int(config["linear_poll_interval_secs"])), 15),
        ("github", bridge.run_github_poll_once, max(30, int(config["github_poll_interval_secs"])), 5),
        ("monitor", bridge.run_monitor_poll_once, max(30, monitor_interval), 10),
    ]
    for name, fn, interval, delay in threads:
        threading.Thread(target=loop, args=(name, fn, interval, delay), daemon=True).start()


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

    swarm_cfg = config["swarm"]
    swarm = SwarmClient(base_url=swarm_cfg["api_url"], token_path=swarm_cfg["token_path"])
    composio = ComposioClient(config["composio_bin"])

    gh_cfg = config["github"]
    gh_bin = config["gh_bin"] or shutil.which("gh") or "gh"
    github = GitHubClient(gh_bin=gh_bin, repo=gh_cfg["repo"], base_branch=gh_cfg["base_branch"])
    bridge = Bridge(config, store, swarm, composio, github, webhook_secret, config_path=config_path)

    stop_event = threading.Event()
    _start_poll_threads(bridge, config, stop_event)

    host = config["listen_host"]
    port = int(config["listen_port"])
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
