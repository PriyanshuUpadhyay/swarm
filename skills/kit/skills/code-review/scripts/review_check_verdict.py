# Review rows, answers, and the final verdict gate.
import hashlib, json, re
from pathlib import Path


CRASH = re.compile(r"\b(crash(es|ed)?|traceback|panics?|uncaught|non-zero exit|exits? [1-9]\d*)\b", re.I)
# A crash word right after a denial, or after one of a few linking words ("cannot crash", "no longer crashes",
# "does not raise a traceback"), names no crash. A denial of another thing ("no guard crashes") does not count.
DENIED = re.compile(r"\b(cannot|can't|never|no|not|won't|doesn't|without)\s+((longer|possibly|even|ever|raise|throw|cause)\s+)?"
                    r"((a|an|any|to)\s+)?$", re.I)


# A note that opens by naming the defect as older than the change stays a note (check.md: a fix needs a defect
# this change introduced). Trial 6: "Older defect, not from this change ... KeyError traceback" ran two more
# rounds. Only the opening counts, so "fixes the older bug but crashes on empty input" is still a crash.
OLDER = re.compile(r"[`*_\s]*((follow-up|potential issue, not confirmed):[`*_\s]*)?(an? )?(older (defect|gap|fault|bug)s?|not (from|added by|introduced by|made by) this change)\b", re.I)


# A defect ask closes only with proof (2026-11-25 review-misses report: 14 outside findings were asks or notes
# that a short owner answer or a comment edit closed). A plain question closes with any answer but `limit:`.
# OLDER owns the openings that name older code, so the two patterns cannot disagree.
UNCONFIRMED = re.compile(r"[`*_\s]*potential issue, not confirmed:", re.I)
PROOF = ("fix:", "disproved:", "limit:")


def defect(problem):
    return bool(UNCONFIRMED.match(problem.strip()) or OLDER.match(problem.strip()))


def closes(kind, problem, answer):
    text = answer.strip().lower()
    if kind == "fix":
        return text.startswith("limit:")
    if not defect(problem):
        return not text.startswith("limit:")
    # check.md, Asks: `disproved:` needs the quoted code line or command, so a bare word cannot close a defect ask.
    return text.startswith(PROOF) and (not text.startswith("disproved:") or bool(re.search(r"`[^`]+`", text)))


def crashes(problem):
    # Keep the verb in “inputs crash rule evaluation”.
    problem = re.sub(r"\bthe crash[ -]rules?\b", "the rule", problem, flags=re.I)
    return not OLDER.match(problem.strip()) and any(not DENIED.search(problem[:m.start()]) for m in CRASH.finditer(problem))


def review_files(d, seats):
    if not seats:
        return sorted(d.glob("02-review*.md"))
    files = [d / "02-review.md", *(d / f"02-review-{seat}.md" for seat in seats)]
    return [f for f in files if f.exists()]



def rows(d, seats=None):
    from review_check import review_files
    out = []
    for f in review_files(d, seats or {}):
        if not f.exists():
            continue
        for line in f.read_text(encoding="utf-8").split("\n"):
            if re.match(r"\|\s*u\d+\s*\|", line):
                cells = [c.strip().replace("\\|", "|") for c in re.split(r"(?<!\\)\|", line)[1:-1]]
                out.append((f.name, cells))
    return out



def answers(path):
    out = []
    for line in path.read_text(encoding="utf-8").split("\n") if path.exists() else []:
        if m := re.match(r"^\s*- (.+?) `(.*)$", line):
            file, text = m.groups()
            alternatives = [(file, text[:split.start()], text[split.end():])
                            for split in re.finditer(r"`: ?", text) if split.start()]
            if alternatives:
                out.append(alternatives)
    return out



def refuted(path):
    """{(file, quote): proof} for each `refuted` row of 02-refute.md: `| file:line | quote | kept or refuted | proof |`."""
    out = {}
    for line in path.read_text(encoding="utf-8").split("\n") if path.exists() else []:
        cells = [c.strip().replace("\\|", "|") for c in re.split(r"(?<!\\)\|", line)[1:-1]]
        if len(cells) == 4 and cells[2].lower() == "refuted":
            out[(cells[0].split(":")[0].strip("`"), cells[1].strip("`"))] = cells[3]
    return out


def verdict(name, only=None):
    """Gate the rows and write 03-verdict.md; with `only` (a seat file name), check only that file's rows and write nothing."""
    from review_check import GENERIC, KINDS, answers, git, home, parse_diff, review_io, revision, rows, tree_digest
    d = home() / name
    units = {u["id"]: u for u in json.loads((d / "units.json").read_text(encoding="utf-8"))}
    diff = parse_diff((d / "diff.patch").read_text(encoding="utf-8"))
    rules = re.search(r"^Rules: (.*)$", (d / "01-units.md").read_text(encoding="utf-8"), re.M).group(1)
    checklist = json.loads((d / "checklist.json").read_text(encoding="utf-8"))
    seats = checklist.pop("seats", {})
    t = json.loads((d / "target.json").read_text(encoding="utf-8")) if (d / "target.json").exists() else {"ci": None}
    problems, seen, kept, done = [], set(), [], {uid: set() for uid in units}
    snapshot = {"open": [], "checks": [], "certain": True}
    symbols = [(u["file"], u["symbol"]) for u in units.values()]
    if len(set(symbols)) != len(symbols):
        snapshot["certain"] = False
    replied = answers(d / "answers.md")
    disproved = refuted(d / "02-refute.md")
    past, history = answers(d / "answers-before.md"), []
    closed = [0] * len(replied)
    selected = [alternatives[0] for alternatives in replied]
    built = "none"
    if t["ci"] and not only:  # the build must pass even with no tool IDs, because a missing import breaks no rule ID
        b = json.loads((d / "build.json").read_text(encoding="utf-8")) if (d / "build.json").exists() else None
        if b is None:
            problems.append("build: no result; run `build <run>`, or `build <run> --run` for an unpushed head")
        elif b["head"] != t["head"] or (t["head"] is None and b["digest"] != tree_digest()):
            problems.append("build: the result is for other code; run `build` again")
        elif b["conclusion"] == "incomplete":
            problems.append(f"build: {b.get('test_error') or 'test evidence is incomplete'}")
        else:
            from review_check import proof
            if (t["ci"].get("tests", False) or proof.runs_tests(t["ci"]["cmd"])) and b["conclusion"] == "success":
                try:
                    evidence = b.get("tests") or {}
                    proof.parsed_tests(d / evidence["path"], evidence["code_mtime_ns"])
                except (KeyError, OSError, ValueError) as error:
                    problems.append(f"build: no usable test result ({error}); run `build` again")
            built = "pass" if b["conclusion"] == "success" else "fail"
            for uid in units:
                done[uid] |= set(checklist[uid].get("tool", []))
            if built == "fail":
                kept.append(("build", f"build {b['name']}", "", "fix", f"build `{b['name']}` failed at "
                             f"{(t['head'] or 'working tree')[:7]}", b["tail"][-1] if b["tail"] else "no output"))
    if only and not (d / only).is_file():
        raise SystemExit(f"{only}: no such file in {d}; name the seat file you wrote")

    simplified = set()
    linted = 0
    for src, cells in rows(d, seats):
        if only and src != only:
            continue
        linted += 1
        if len(cells) != 7:
            problems.append(f"{src}: a row has {len(cells)} cells, not 7: {' | '.join(cells)}")
            continue

        uid, rule, loc, quote, kind, problem, proof = cells
        quote, kind = quote.strip("`"), kind.lower()
        ids = {r.strip().strip("`") for r in rule.split(",")} - {"-", ""}
        u = units.get(uid)
        if u is None or kind not in KINDS or not quote:
            problems.append(f"{uid}: unknown unit, kind not in {'/'.join(KINDS)}, or no quote")
            continue
        if kind in ("fix", "ask", "note") and len(ids) > 1:
            problems.append(f"{uid}: a {kind} row names one rule, or `-` for a finding that no rule owns")
            continue

        unknown = ids - set(checklist[uid]["rules"]) - set(checklist[uid].get("tool", []))
        for rule_id in sorted(unknown):
            problems.append(f"{uid}: {rule_id} is not in this unit's checklist")
        ids -= unknown
        if ids & set(checklist[uid].get("tool", [])):
            problems.append(f"{uid}: {', '.join(sorted(ids & set(checklist[uid]['tool'])))} belongs to the build gate, not a seat")
            continue

        if seats and src == "02-review.md":
            owners = checklist[uid].get("owners", {})
            owned = {r for r in ids if r in owners}
            if owned:
                for seat in sorted({owners[r] for r in owned}):
                    names = ', '.join(sorted(r for r in owned if owners[r] == seat))
                    problems.append(f"{uid}: chair row names {names} owned by seat {seat}")
                continue
        elif seats:
            seat = src.removeprefix("02-review-").removesuffix(".md")
            wrong = {r for r in ids if checklist[uid].get("owners", {}).get(r) != seat}
            if wrong or uid not in seats[seat]["units"]:
                problems.append(f"seat {seat}: {uid}: row includes checks owned by another seat: {', '.join(sorted(wrong))}")
                continue

        if proof.lower().strip(". ") in GENERIC:
            problems.append(f"{uid} {rule}: a {kind} needs a proof that names the case, the input, or why the rule cannot apply")
            continue

        passing = kind in ("pass", "n/a")
        path = u["file"] if passing else loc.split(":")[0].strip("`")
        lo, hi = u["range"]
        simplify = src == "02-review-simplify.md"
        if simplify and path != u["file"]:
            problems.append(f"{uid}: cite this unit and put other files in the proof")
            continue
        info = diff.get(path, {})
        removed = [line for n, line in info.get("removed", []) if not simplify or lo <= n <= hi]

        if passing:
            head_file = d / "head" / u["file"]
            head = head_file.read_text(encoding="utf-8").splitlines() if head_file.exists() else []
            scope = head[max(lo - 1, 0):hi] + removed
        else:  # the quote must be at the line the row names, or in code the diff removed from that file
            at = re.search(r":(\d+)(?:-(\d+))?", loc)
            new = info.get("new", {})
            numbers = [n for n in range(int(at.group(1)), int(at.group(2) or at.group(1)) + 1) if n in new] if at else []
            if simplify:
                numbers = [n for n in numbers if lo <= n <= hi]
            new_lines = [new[n] for n in numbers]

            # Context lines are older code. Moved lines still count: moving a line can remove its guard.
            made = [new[n] for n in numbers if n in info.get("added", ())]
            # A broken TASTE rule is an owner requirement, not an optional suggestion (eval round 5).
            if kind == "note" and any(quote in line for line in made):
                if crashes(problem) or any(i.startswith("TASTE-") for i in ids):
                    kind = "fix"

            # Refute before matching answers: the owner can close a refuted fix with a plain answer,
            # even when its wording would otherwise require proof of an older defect (owner, 2026-12-03).
            why = disproved.get((path, quote)) if kind == "fix" else None
            if why:
                kind = "ask"
            matches = [(i, match) for i, alternatives in enumerate(replied)
                       if (match := next((alt for alt in alternatives if alt[0] == path
                                          and any(alt[1] == source.strip() for source in new_lines)
                                          and (closes(kind, "" if why else problem, alt[2])
                                               or (why and closes("fix", problem, alt[2])))), None))] if kind in ("ask", "fix") else []
            scope = new_lines + removed

        if not any(quote in line for line in scope):
            where = "in the unit" if passing else f"at {loc.strip('`')} or in code removed from {path}"
            problems.append(f"{uid}: quote not found {where}: {quote!r}")
            continue

        if simplify:
            simplified.add(uid)
        seen.add(uid)
        done[uid] |= ids

        if kind in ("fix", "ask", "note"):
            open_defect = kind == "ask" and not matches and defect(problem)  # read before the rule ID goes in front
            problem = f"{rule}: {problem}" if ids else problem
            if kind == "ask" and not matches:
                # A source line may hold "`: " itself, so take the reading whose quote is a line of this unit.
                history += [f"Open: {alt[0]} `{alt[1]}`: a defect ask closes only with fix:, disproved: and a quoted "
                            "line in backticks, or limit:"
                            for alternatives in replied if open_defect
                            for alt in [a for a in alternatives if a[0] == path
                                        and any(a[1] == source.strip() for source in new_lines)][:1]]
                for alternatives in past:
                    match = next((alt for alt in alternatives if alt[0] == path
                                  and any(alt[1] == source.strip() for source in new_lines)), None)
                    if match:
                        file, line, answer = match
                        history.append(f"History: {file} `{line}`: {answer}")
            if kind in ("ask", "fix") and matches:
                normalized = []
                for i, match in matches:
                    closed[i] += 1
                    selected[i] = match
                    text = match[2].strip()
                    normalized.append((text, text.lower().startswith("fix:")))
                answer, is_fix = next((item for item in normalized if item[1]), normalized[0])
                kind = "limit" if kind == "fix" or answer.lower().startswith("limit:") else "fix" if is_fix else "answered"
                if kind == "fix":
                    problem = answer
                elif kind == "limit":
                    proof = answer[6:].strip()
                else:
                    proof = answer
            if why:  # a refuted row keeps its mark and proof, also when an answer closed it
                if why.lower().strip(". ") in GENERIC:
                    problems.append(f"02-refute.md {path} `{quote}`: a refuted row needs a proof that names the input or the code")
                problem = f"refuted: {problem}"
                proof = why if kind == "ask" else f"{proof} (refute proof: {why})"
            kept.append((uid, loc, quote, kind, problem, proof))
        evidence = sorted({line.strip() for line in scope if quote in line})
        if len(evidence) != 1 or u["symbol"].startswith(("hunk ", "deleted ")):
            snapshot["certain"] = False
        for rule_id in sorted(ids or {"-"}):
            identity = [u["file"], u["symbol"], rule_id, evidence]
            if rule_id == "-":
                identity.append(problem.strip())
            snapshot["checks"].append([*identity, kind])
            if kind in ("fix", "ask"):
                snapshot["open"].append(identity)
    for alternatives, match, n in zip(replied, selected, closed):
        path, quote, answer = match if n else min(alternatives, key=lambda alt: len(alt[2]))
        text = answer.strip()
        body = re.sub(rf"^(?:{'|'.join(PROOF)})\s*", "", text, flags=re.I)
        if body.lower().strip(". ") in GENERIC:
            problems.append(f"answers.md {path} `{quote}`: an answer needs a record the user approved or a failing test")

    if "simplify" in seats and only in (None, "02-review-simplify.md"):
        problems += [f"seat simplify: {uid}: no row" for uid in seats["simplify"]["units"] if uid not in simplified]
    if only:
        # Seat lint returns before verdict so a bad quote goes back to the seat that wrote it.
        if not linted:
            problems.append(f"{only}: no row starts with | u<n> |, so nothing was checked")
        print(*(re.sub(r"[\x00-\x08\x0b-\x1f\x7f-\x9f]", "", p) for p in problems or [f"{only}: rows ok"]), sep="\n")
        return 1 if problems else 0

    for seat, label in (("whole", "Intent"), ("simplify", "Simplify")):
        report = d / f"02-review-{seat}.md"
        if seat in seats and not (report.is_file() and re.search(rf"^{label}: +\S", report.read_text(encoding="utf-8"), re.M)):
            problems.append(f"seat {seat}: {report.name} needs a nonempty `{label}:` line; see references/{seat}.md")

    missing = {uid: [r for r in checklist[uid]["rules"] if r not in done[uid]] for uid in units}
    if seats:
        for seat, plan in seats.items():
            for uid in plan["units"]:
                gaps = [r for r in missing[uid] if checklist[uid]["owners"][r] == seat]
                if gaps:
                    problems.append(f"seat {seat}: {uid}: no result for {', '.join(gaps)}")
    else:
        problems += [f"{uid}: no result for {', '.join(m)}" for uid, m in missing.items() if m]
    problems += [f"{uid}: no row ({u['file']} {u['symbol']})" for uid, u in units.items() if uid not in seen]
    checks = sum(len(c["rules"]) + len(c.get("tool", [])) for c in checklist.values())
    checked = sum(len(done[uid] & set(c["rules"] + c.get("tool", []))) for uid, c in checklist.items())

    count = {k: sum(1 for r in kept if r[3] == k) for k in ("fix", "ask", "note", "answered", "limit")}
    if problems:
        status, word = "blocked gate failed", "INCOMPLETE"
    else:
        status = "done"
        word = "REQUEST CHANGES" if count["fix"] else "NEEDS DISCUSSION" if count["ask"] else "APPROVE"

    # A commit after the reviewed head is code that no seat saw, so an APPROVE no longer holds (2026-11-25
    # review-misses report: 13 outside findings were on fix commits pushed after the last run). Another branch
    # in the checkout is not a later commit, so only a head that HEAD descends from counts.
    later = []
    if t.get("head") and git("merge-base", t["head"], "HEAD", check=False).strip() == t["head"]:
        later = git("log", "--reverse", "--format=%h %s", f"{t['head']}..HEAD").splitlines()
    if later and word == "APPROVE":
        word = "STALE"

    line3 = (f"Verdict: {word} ({len(seen)} of {len(units)} units, {checked} of {checks} checks; {count['fix']} fix, {count['ask']} ask, "
             f"{count['note']} note, {count['answered']} answered, {count['limit']} limit; rules: {'none' if rules == 'none' else Path(rules).name}; build: {built})")
    uses = ", ".join(f"{f.stem}@{revision(f)}" for f in [d / "01-units.md", *sorted(d.glob("02-review*.md")),
                                                          *[f for f in [d / "02-refute.md", d / "build.json", d / "answers.md"] if f.exists()]])
    body = [line3, "", *(f"- {p}" for p in problems), *(f"- not reviewed: {c}" for c in later),
            *(f"- {k} `{loc}` {problem} ({'answer' if k == 'answered' else 'limit' if k == 'limit' else 'proof'}: {proof})"
              for _, loc, _, k, problem, proof in kept),
            *(f"Answered: {path} `{quote}` closes {n} {'fixes' if answer.strip().lower().startswith('limit:') else 'asks'}"
              for (path, quote, answer), n in zip(selected, closed)), *history]
    rest = f"Uses: {uses}\n" + "\n".join(body) + "\n"
    rev = f" {hashlib.sha1(rest.encode()).hexdigest()[:12]}" if status == "done" else ""
    (d / "03-verdict.md").write_text(f"Status: {status}{rev}\n{rest}", encoding="utf-8")
    snapshot["complete"] = not problems and built != "fail"
    snapshot["checks"] = sorted(snapshot["checks"])
    snapshot["open"] = sorted(snapshot["open"])
    snapshot["verdict"] = revision(d / "03-verdict.md")
    review_io.write_step(d / "snapshot.json", json.dumps(snapshot, indent=2) + "\n")
    print(*(re.sub(r"[\x00-\x08\x0b-\x1f\x7f-\x9f]", "", line) for line in body if line), sep="\n")
    return 1 if problems else 0

