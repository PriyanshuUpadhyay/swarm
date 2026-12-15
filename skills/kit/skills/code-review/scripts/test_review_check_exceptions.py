# Repo exception sections and wire-schema C-9 matching.
from test_review_check_support import *


def test_repo_exceptions_and_schema_c9():
    """Only `## Exceptions (do not flag)` skips rule parsing and reaches rules.md; C-9 reaches wire schemas."""
    with scratch_repo("lens-exc"):
        base = commit({"service.ts": "export const x = 1;\n", "orders.proto": 'syntax = "proto3";\n',
                       "rpc/orders.capnp": "@0x1;\n", "schema/openapi.yaml": "openapi: 3.1.0\n"}, "base")
        head = commit({"service.ts": "export const x = 2;\n", "orders.proto": 'syntax = "proto3";\nmessage Order {}\n',
                       "rpc/orders.capnp": "@0x1;\nstruct Order {}\n",
                       "schema/openapi.yaml": "openapi: 3.1.0\ninfo:\n  title: Orders\n"}, "head")

        rules = Path.home() / ".review-check" / "rules" / "lens-exc.md"
        rules.parent.mkdir(parents=True, exist_ok=True)
        rules.write_text("## Exceptions (do not flag)\n\n~~~sh\n# Expected in CI\n~~~\n\n- `C-1` Coordinator classes are deliberate.\n",
                         encoding="utf-8")
        rc.start(f"{base}..{head}")

        run = Path("tmp/review-check") / f"range-{base[:7]}-{head[:7]}-01"
        units = {u["file"]: u["id"] for u in json.loads((run / "units.json").read_text(encoding="utf-8"))}
        checklist = load_checklist(run)
        seats = json.loads((run / "checklist.json").read_text(encoding="utf-8"))["seats"]
        rules_md = (run / "rules.md").read_text(encoding="utf-8")

        assert "repo" not in seats, f"exceptions must not create a repo seat: {seats}"
        assert checklist[units["service.ts"]]["owners"]["C-1"] == "lens", checklist[units["service.ts"]]["owners"]
        assert "## Exceptions (do not flag)" in rules_md and "Coordinator classes are deliberate." in rules_md
        for schema in ("orders.proto", "rpc/orders.capnp", "schema/openapi.yaml"):
            assert "C-9" in checklist[units[schema]]["rules"], (schema, checklist[units[schema]])
            assert "C-1" not in checklist[units[schema]]["rules"], (schema, checklist[units[schema]])

        rules.write_text("## Exceptions and error handling\n\n- `ERR-1` Do not swallow errors.\n", encoding="utf-8")
        assert [r["id"] for r in rc.load_rules([rules], repo_files=[rules])] == ["ERR-1"]
        assert rc.exceptions_of([rules]) == ""
