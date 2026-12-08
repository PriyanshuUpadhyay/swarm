"""Run: python3 test_reach.py"""
import json, os, subprocess, sys, tempfile, time
from pathlib import Path

SCRIPT = Path(__file__).with_name("reach.py")

# Stand-ins for curl, playwriter, and the Keychain. curl answers from $FAKE_CURL, a JSON map of URL substring to
# [body, status]; an unmatched URL gets a 403. playwriter prints $FAKE_PAGE as the page.
CURL = """#!/usr/bin/env python3
import json, os, sys
url = sys.argv[-1]
for part, (body, code) in json.loads(os.environ.get("FAKE_CURL", "{}")).items():
    if part in url:
        print(body + "\\n" + str(code), end="")
        break
else:
    print("Forbidden\\n403", end="")
"""
PLAYWRITER = """#!/bin/sh
case "$1" in
  session) [ "$2" = new ] && echo "Session s1 created" ;;
  -s) printf '%s\\n' "$FAKE_PAGE" ;;
esac
"""
# security prints $FAKE_KEY as the stored key, or fails like an absent entry.
SECURITY = """#!/bin/sh
[ -n "$FAKE_KEY" ] && echo "$FAKE_KEY" || exit 44
"""


def reach(*args, curl=None, page="", key=""):
    root = Path(tempfile.mkdtemp())
    (root / "curl").write_text(CURL)
    (root / "playwriter").write_text(PLAYWRITER)
    (root / "security").write_text(SECURITY)
    for f in ("curl", "playwriter", "security"):
        (root / f).chmod(0o755)
    env = {k: v for k, v in os.environ.items() if k not in ("S2_API_KEY", "OPENALEX_API_KEY", "TINYFISH_API_KEY", "MONID_API_KEY")}
    env.update({"PATH": f"{root}:/usr/bin:/bin", "FAKE_CURL": json.dumps(curl or {}), "FAKE_KEY": key,
                "FAKE_PAGE": page, "REACH_LAST30DAYS": str(root / "absent.py")})
    return subprocess.run([sys.executable, "-I", SCRIPT, *args], capture_output=True, text=True, env=env)


def test_search_hn_gives_stories():
    hits = {"hits": [{"objectID": "42", "title": "AGENTS.md study", "created_at": "2026-10-01T00:00:00Z"}]}
    r = reach("search", "hn", "AGENTS.md", curl={"hn.algolia.com": [json.dumps(hits), 200]})
    assert r.returncode == 0, r.stderr
    assert json.loads(r.stdout)["url"] == "https://news.ycombinator.com/item?id=42"


def test_search_survives_a_story_without_a_date():
    hits = {"hits": [{"objectID": "42", "title": "AGENTS.md study", "created_at": None}]}
    r = reach("search", "hn", "AGENTS.md", curl={"hn.algolia.com": [json.dumps(hits), 200]})
    assert r.returncode == 0, r.stderr
    assert json.loads(r.stdout)["date"] == ""


def test_a_bad_days_value_is_a_usage_error():
    for days in ([], ["x"]):
        assert reach("search", "hn", "AGENTS.md", "--days", *days).returncode == 2


def test_read_falls_back_to_the_browser_when_the_reader_is_blocked():
    r = reach("read", "https://example.com/post", page="The post text")
    assert r.returncode == 0, r.stderr
    assert "The post text" in r.stdout


def test_read_uses_tinyfish_when_the_reader_is_blocked():
    page = {"results": [{"title": "Post", "text": "The rendered text"}], "errors": []}
    r = reach("read", "https://example.com/post", key="k1",
              curl={"api.fetch.tinyfish.ai": [json.dumps(page), 200]})
    assert r.returncode == 0, r.stderr
    assert "The rendered text" in r.stdout
    assert "read_tinyfish ok" in r.stderr


def test_search_reddit_keeps_only_monid_posts_inside_the_window():
    today = time.strftime("%Y-%m-%dT00:00:00Z", time.gmtime())
    run = {"status": "COMPLETED", "output": {"posts": [
        {"title": "New post", "url": "https://www.reddit.com/r/a/1", "postedAt": today, "likes": 5},
        {"title": "Old post", "url": "https://www.reddit.com/r/a/2", "postedAt": "2020-01-01T00:00:00Z"}]}}
    r = reach("search", "reddit", "claude code", "--days", "7", key="k1",
              curl={"api.monid.ai/v1/run": [json.dumps(run), 200]})
    assert r.returncode == 0, r.stderr
    assert [json.loads(l)["title"] for l in r.stdout.splitlines()] == ["New post"]


def test_search_reddit_skips_monid_without_a_key():
    r = reach("search", "reddit", "claude code", page="Reddit results page")
    assert r.returncode == 0, r.stderr
    assert "reddit_monid failed: no MONID_API_KEY" in r.stderr
    assert "Reddit results page" in r.stdout


def test_blocked_when_every_route_fails():
    r = reach("read", "https://example.com/post", page="")
    assert r.returncode == 3
    assert "blocked: example.com:" in r.stderr


def test_paper_refs_from_semantic_scholar():
    refs = {"data": [{"citedPaper": {"title": "Agent READMEs", "year": 2025, "externalIds": {"ArXiv": "2511.12884"}}}]}
    r = reach("paper", "2602.11988", "refs", curl={"api.semanticscholar.org": [json.dumps(refs), 200]})
    assert r.returncode == 0, r.stderr
    assert json.loads(r.stdout)["url"] == "https://arxiv.org/abs/2511.12884"


def test_paper_uses_the_keychain_key():
    work = {"id": "https://openalex.org/W1"}
    refs = {"results": [{"title": "Agent READMEs", "doi": "https://doi.org/10.48550/arXiv.2511.12884"}]}
    r = reach("paper", "2602.11988", "refs", key="k1", curl={
        "select=id,referenced_works&api_key=k1": [json.dumps(work), 200],
        "cited_by:W1&per-page=100&select=title,publication_date,doi,id&api_key=k1": [json.dumps(refs), 200]})
    assert r.returncode == 0, r.stderr
    assert json.loads(r.stdout)["title"] == "Agent READMEs"


if __name__ == "__main__":
    for name, fn in list(globals().items()):
        if name.startswith("test_"):
            fn()
            print("ok", name)
