"""Draw plan.md as plan.html, the one page the owner reviews: plan_chart.py runs it; see its docstring."""

import hashlib
import html
import re
import sys
from pathlib import Path

KIT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(KIT / "references"))  # python3 -I does not add it
from step_brief import briefs  # noqa: E402
from block_resolver import frontmatter, read_parents, read_toml, resolve_blocks  # noqa: E402

ASSETS = Path(__file__).resolve().parents[1] / "assets"


def parents():
    return read_parents({p.parent.name: p for p in sorted((KIT / "blocks").glob("*/SKILL.md"))})


CSS = """
:root{--bg:#f7f6f2;--panel:#fff;--ink:#1d1d1b;--muted:#5f5d57;--line:#d9d6cc;--block:#2f6fde;--step:#1d8a5b;--warn:#b26b00;
--block-bg:#e7efff;--step-bg:#e2f4ec;--warn-bg:#fff3dd;--code:#f0eee7}
@media (prefers-color-scheme:dark){:root:not([data-theme="light"]){--bg:#141413;--panel:#1e1e1c;--ink:#ecebe6;--muted:#a6a39b;
--line:#3a3935;--block:#7aa7ff;--step:#5fd3a0;--warn:#f0b450;--block-bg:#1d2a44;--step-bg:#16342a;--warn-bg:#3a2d14;--code:#2a2926}}
:root[data-theme="dark"]{--bg:#141413;--panel:#1e1e1c;--ink:#ecebe6;--muted:#a6a39b;--line:#3a3935;--block:#7aa7ff;--step:#5fd3a0;
--warn:#f0b450;--block-bg:#1d2a44;--step-bg:#16342a;--warn-bg:#3a2d14;--code:#2a2926}
*{box-sizing:border-box}html{scroll-padding-top:56px}
html,body{margin:0;background:var(--bg);color:var(--ink);font:16px/1.6 Inter,system-ui,sans-serif}
main{max-width:980px;margin:0 auto;padding:0 16px 80px}
nav{position:sticky;top:0;z-index:5;background:var(--bg);border-bottom:1px solid var(--line);margin:0 -16px;padding:10px 16px;
display:flex;gap:14px;overflow-x:auto;font-size:14px;white-space:nowrap}
nav a{color:var(--muted);text-decoration:none}nav a:hover{color:var(--ink)}
.toggle{margin-left:auto;background:none;border:1px solid var(--line);color:var(--ink);border-radius:6px;padding:2px 8px;cursor:pointer;font:inherit}
h1{font-size:clamp(26px,4.5vw,38px);line-height:1.15;margin:24px 0 12px;letter-spacing:-.02em}
h2{font-size:24px;margin:52px 0 8px;letter-spacing:-.01em}h3{font-size:17px;margin:0 0 6px}p{margin:8px 0}
.muted{color:var(--muted);font-size:14px}.lede{font-size:18px;color:var(--muted);max-width:760px}
.strip,.answer{display:grid;grid-template-columns:repeat(auto-fit,minmax(190px,1fr));gap:12px;margin:20px 0}
.card{background:var(--panel);border:1px solid var(--line);border-radius:12px;padding:14px 16px}
.card .k{font-size:12px;text-transform:uppercase;letter-spacing:.06em;color:var(--muted)}
.card .v{font-size:17px;font-weight:600;margin:4px 0;line-height:1.35}
.stat b{display:block;font-size:26px;line-height:1.2}.stat span{color:var(--muted);font-size:13px}
.legend{display:flex;flex-wrap:wrap;gap:16px;font-size:14px;color:var(--muted);margin:4px 0 0}
.legend span::before{content:"";display:inline-block;width:12px;height:12px;border-radius:3px;margin-right:6px;vertical-align:-1px;background:var(--c)}
.callout{border-radius:10px;padding:12px 16px;background:var(--warn-bg);border:1px solid var(--warn)}
.part{background:var(--panel);border:1px solid var(--line);border-left:5px solid var(--c);border-radius:10px;padding:14px 16px;margin:14px 0}
.part.block{--c:var(--block)}.part.step{--c:var(--step)}
.part ul{margin:6px 0 0;padding-left:20px}.part li{margin:3px 0}
.tag{display:inline-block;font-size:11px;font-weight:700;letter-spacing:.05em;text-transform:uppercase;border-radius:999px;padding:1px 9px;margin-right:6px;vertical-align:2px}
.tag.known{background:var(--step-bg);color:var(--step);border:1px solid var(--step)}
.tag.check{background:var(--warn-bg);color:var(--warn);border:1px solid var(--warn)}
.src{font-size:13px;color:var(--muted);margin-right:6px}.src::after{content:" ·"}
.so{border-top:1px dashed var(--line);margin-top:10px;padding-top:8px}.so b{color:var(--c)}
.stepid{float:right;font-size:13px}.stepid code{color:var(--muted)}
.chips{display:flex;flex-wrap:wrap;gap:6px;margin:6px 0}.chips code{border:1px solid var(--line)}
li.sb{list-style:none;margin-left:-20px;margin-top:8px;font-size:14px;color:var(--muted)}
code{font:13.5px "JetBrains Mono",ui-monospace,monospace;background:var(--code);padding:1px 5px;border-radius:4px;overflow-wrap:anywhere}
pre{background:var(--code);border-radius:8px;padding:10px 12px;overflow-x:auto}pre code{padding:0;background:none}
a{color:var(--block)}
.tablewrap{overflow-x:auto;border:1px solid var(--line);border-radius:10px;margin:10px 0}
table{width:100%;border-collapse:collapse;font-size:14.5px;background:var(--panel)}
th,td{border-bottom:1px solid var(--line);padding:8px 10px;text-align:left;vertical-align:top}
td:first-child code{white-space:nowrap}th{font-size:12px;text-transform:uppercase;letter-spacing:.05em;color:var(--muted)}
details{background:var(--panel);border:1px solid var(--line);border-radius:10px;padding:10px 14px;margin:14px 0}
summary{cursor:pointer;font-weight:600}
.flow{list-style:none;margin:0;padding:0;display:flex;gap:28px}
.flow>li{flex:1;min-width:0;position:relative;border:1px solid var(--line);border-radius:8px;padding:8px 10px;background:#fff;font-size:14px}
.flow>li:not(:last-child)::after{content:"→";position:absolute;right:-21px;top:50%;transform:translateY(-50%)}
@media (max-width:600px){.flow{flex-direction:column}.flow>li:not(:last-child)::after{content:"↓";right:auto;top:auto;
left:50%;bottom:-25px;transform:translateX(-50%)}}
.chart,.figure{background:#fafafa;color:#1d1d1b;border:1px solid var(--line);border-radius:12px;padding:12px;margin:12px 0;overflow-x:auto}
.figure{overflow:auto;position:relative;isolation:isolate;contain:paint}
.pele{--pele-bg:#fafafa;--pele-font:Inter,system-ui,sans-serif}
"""


def inline(text):
    """Escape text, then show each `code` span as <code>, and **bold**, *italic*, and http(s) links."""
    out = []
    for i, part in enumerate(re.split(r"(`[^`]+`)", text)):
        if i % 2:
            out.append(f"<code>{html.escape(part[1:-1])}</code>")
            continue
        part = html.escape(part, quote=False)
        links = []  # a URL may hold `*`, so links are set aside before bold and italic
        part = re.sub(r"\[([^\]]+)\]\((https?://(?:[^()\s\"]|\([^()\s\"]*\))+)\)", lambda m: links.append(m) or f"\0{len(links) - 1}\0", part)
        part = re.sub(r"\*\*(.+?)\*\*", r"<strong>\1</strong>", part)
        part = re.sub(r"(?<![\w*])\*(?!\s)(.+?)\*(?!\w)", r"<em>\1</em>", part)
        out.append(re.sub(r"\0(\d+)\0", lambda m: f'<a href="{links[int(m[1])][2]}">{links[int(m[1])][1]}</a>', part))
    return "".join(out)


def slug(text):
    return re.sub(r"[^a-z0-9]+", "-", re.sub(r"<[^>]+>", "", text).lower()).strip("-")


# An html fence is a drawn diagram (blocks/html-diagram), so it may use only these tags and attributes; anything
# else could run code or restyle the page the owner approves.
TAGS = {"figure", "figcaption", "div", "span", "p", "ol", "ul", "li", "b", "strong", "i", "em", "code", "small", "br",
        "table", "thead", "tbody", "tr", "th", "td", "h3", "h4"}
# No `style`: an inline style can hide text from the owner or cover the page, so a diagram uses the page classes.
ATTRS = re.compile(r"(?:class|id|title|role|aria-[\w-]+|data-[\w-]+)$")


def unsafe(text):
    """The first tag or attribute of an html fence that a drawn diagram may not use, or None."""
    # A quoted value may hold `>`, so the tag runs to the first `>` outside quotes.
    for tag in re.finditer(r"""<\s*(/?)\s*([^\s/>]*)((?:"[^"]*"|'[^']*'|[^>"'])*)(>?)""", text):
        if tag[2].lower() not in TAGS or not tag[4]:
            return tag[0]  # an unknown tag, or a tag that a stray quote keeps from closing
        # Each attribute is a name with an optional quoted or plain value; a stray quote or `=` is refused,
        # because a browser and this check could then split the tag in different places.
        attrs = re.findall(r"""\s*([^\s=/>"'`<]+)(?:\s*=\s*("[^"]*"|'[^']*'|[^\s>"'`=<]+))?""", tag[3])
        rest = re.sub(r"""\s*([^\s=/>"'`<]+)(?:\s*=\s*("[^"]*"|'[^']*'|[^\s>"'`=<]+))?""", "", tag[3])
        if rest.strip(" \t\n/"):
            return rest.strip()
        for attr, _ in attrs:
            if not ATTRS.match(attr.lower()):
                return f"{attr}="
    return None


ITEM = re.compile(r"( *)(- |\d+\. )(.*)")


def items(lines, i):
    """(html, next i) for the list that starts at lines[i]; a deeper indent opens a nested list."""
    depth = len(ITEM.match(lines[i])[1])
    tag = "ol" if ITEM.match(lines[i])[2][0].isdigit() else "ul"
    out = []
    while i < len(lines) and (m := ITEM.match(lines[i])) and len(m[1]) >= depth:
        if len(m[1]) > depth:
            inner, i = items(lines, i)
            out[-1] = out[-1].removesuffix("</li>") + inner + "</li>"
            continue
        out.append(f"<li>{inline(m[3])}</li>")
        i += 1
    return f"<{tag}>{''.join(out)}</{tag}>", i


def convert(md):
    """HTML for the fixed plan.md shape: headings, paragraphs, lists, tables, fences, and the <details> fold.
    A `mermaid` fence becomes a chart, and an `html` fence, a diagram the agent drew, goes in as written."""
    lines, out, i = md.splitlines(), [], 0
    while i < len(lines):
        line = lines[i]
        if m := re.match(r"`{3,}", line):
            lang, body = line[len(m[0]):].strip(), []
            i += 1
            while i < len(lines) and not (lines[i].strip().startswith(m[0]) and set(lines[i].strip()) == {"`"}):
                body.append(lines[i])
                i += 1
            text = "\n".join(body)
            if lang == "html" and (bad := unsafe(text)):
                raise SystemExit(f"an html fence holds `{bad}`; a drawn diagram uses only plain tags with class, id, title, role, aria-, and data- attributes")
            out.append(f'<div class="chart">{html.escape(text)}</div>' if lang == "mermaid"
                       else f'<div class="figure">{" ".join(text.splitlines())}</div>' if lang == "html"
                       else f"<pre><code>{html.escape(text)}</code></pre>")
        elif m := re.match(r"(#{1,3}) (.*)", line):
            level, text = len(m[1]), inline(m[2])
            out.append(f'<h{level} id="{slug(text)}">{text}</h{level}>')
        elif line.startswith("|"):
            rows = []
            while i < len(lines) and lines[i].startswith("|"):
                if not lines[i].startswith("|---"):
                    rows.append([c.strip().replace("\\|", "|") for c in re.split(r"(?<!\\)\|", lines[i].strip().strip("|"))])
                i += 1
            head, *body = rows or [[]]
            out.append('<div class="tablewrap"><table><thead><tr>' + "".join(f"<th>{inline(c)}</th>" for c in head)
                       + "</tr></thead><tbody>" + "".join("<tr>" + "".join(f"<td>{inline(c)}</td>" for c in r) + "</tr>"
                                                          for r in body) + "</tbody></table></div>")
            continue
        elif ITEM.match(line):
            text, i = items(lines, i)
            out.append(text)
            continue
        elif line.strip() in ("<details>", "</details>"):
            out.append(line.strip())
        elif m := re.fullmatch(r"<summary>(.*)</summary>", line.strip()):
            out.append(f"<summary>{inline(m[1])}</summary>")
        elif line.strip() and not line.startswith("<!--"):
            out.append(f"<p>{inline(line)}</p>")
        i += 1
    return "\n".join(out)


def ledger_rows(ledger, status):
    """[(block, why)] of one Status, each part right under its parent when the parent has the same Status."""
    part_of = {part: parent for parent, parts in parents().items() for part in parts}
    names = {b for b, (s, _) in ledger.items() if s == status}
    under = {b: part_of[b] for b in names if part_of.get(b) in names}
    return [(b, ledger[b][1]) for b in sorted(names, key=lambda b: (under.get(b, b), b in under, b))]


def skill_blocks(rows, ledger):
    """The Skill blocks section as Markdown: Used and Offered from the blocks table, each with its SKILL.md
    description, then every other kit block folded."""
    files = sorted((KIT / "blocks").glob("*/SKILL.md"))
    desc = {f.parent.name: frontmatter(f.read_text(encoding="utf-8"), f.parent.name)[0].get("description", "")
            for f in files}
    does = {b: d.split(" Use when ")[0] for b, d in desc.items()}
    when = {b: d.partition(" Use when ")[2].rstrip(".") or "—" for b, d in desc.items()}
    selected = resolve_blocks(None, {r[0]: r[3] for r in rows}, "default", blocks_dir=KIT / "blocks", pack=False)
    steps = {b: [n for n, blocks in selected.items() if b in blocks] for b in desc}
    cell = lambda text: text.replace("|", "\\|")
    used, offered = ledger_rows(ledger, "Chosen"), ledger_rows(ledger, "Offered")
    base = [b for b in read_toml(KIT / "blocks" / "blocks.toml").get("base", []) if b in desc and b not in ledger]
    rest = [b for b in desc if b not in ledger and b not in base]
    always = f", loads {', '.join(f'`{b}`' for b in base)} in each step of a repo with a `.blocks.toml`," if base else ""
    out = ["## Skill blocks", "",
           f"A skill block is one small rule file in the kit that a step follows. The kit has {len(desc)}. "
           f"This plan uses {len(used)}, offers {len(offered)} more{always} and leaves {len(rest)} out. "
           'Say "add X" or "drop X" to change the plan.', "",
           f"### Used in this plan ({len(used)})", "", "| Block | What it does | Why it is here | Step |", "|---|---|---|---|"]
    out += [f"| `{b}` | {cell(does.get(b, '(not in the kit)'))} | {cell(why)} | {', '.join(steps.get(b, []))} |" for b, why in used]
    if offered:
        out += ["", f"### Offered, left off ({len(offered)})", "", "| Block | What it does | Why it is off |", "|---|---|---|"]
        out += [f"| `{b}` | {cell(does.get(b, '(not in the kit)'))} | {cell(why)} |" for b, why in offered]
    out += ["", "<details>", f"<summary>Other blocks in the kit ({len(rest)}), and when each one is used</summary>", "",
            "| Block | What it does | Used when |", "|---|---|---|"]
    out += [f"| `{b}` | {cell(does[b])} | {cell(when[b])} |" for b in rest]
    return "\n".join(out + ["", "</details>", ""])


def dress(body):
    """C's look: question cards, a problem callout, block and step cards with tags and search chips."""
    parts = re.split(r'(<h2 id="[^"]+">.*?</h2>)', body)
    for n in range(2, len(parts), 2):
        head, part = parts[n - 1], parts[n]
        if 'id="what-you-will-get"' in head:
            part = re.sub(r"<ol>(.*?)</ol>", lambda m: '<div class="answer">' + "".join(
                f'<div class="card"><div class="k">Question {i}</div><div class="v">{q}</div></div>'
                for i, q in enumerate(re.findall(r"<li>(.*?)</li>", m[1]), 1)) + "</div>", part, flags=re.S)

        elif 'id="what-changes"' in head:  # the Before and the After lines in one box
            part = f'<div class="callout">{part.strip()}</div>\n'

        elif 'id="known-and-to-check"' in head or 'id="steps"' in head:
            kind = "block" if "known" in head else "step"
            chunks = re.split(r"(?=<h3 )", part)
            part = chunks[0] + "".join(f'<section class="part {kind}">{c}</section>' for c in chunks[1:])

            part = re.sub(r"<p>Known \(([^)]*)\)\. ", r'<p><span class="tag known">Known</span><span class="src">\1</span> ', part)
            part = re.sub(r"<p>To check in step (\d+)[,.]? ?", r'<p><span class="tag check">To check · step \1</span> ', part)
            part = re.sub(r"<p>So in this (plan|design): ", r'<p class="so"><b>So in this \1:</b> ', part)
            part = re.sub(r"<p>Step: (<code>[^<]+</code>)</p>", r'<span class="stepid">\1</span>', part)
            part = re.sub(r"<li>(Seed searches[^<]*)<ul>(.*?)</ul></li>", lambda m: f'<li>{m[1]}<div class="chips">'
                          + "".join(s if s.startswith("<code>") else f"<code>{s}</code>" for s in re.findall(r"<li>(.*?)</li>", m[2]))
                          + "</div></li>", part)
            part = re.sub(r"<li>Skill blocks: (.*?)</li>", r'<li class="sb">Skill blocks: \1</li>', part)

        parts[n] = part
    return "".join(parts)


def render(text, rows, ledger):
    """plan.html: the whole plan.md as one page in the readable layout, with the Skill blocks section."""
    digest = hashlib.sha256(text.encode("utf-8")).hexdigest()  # start_plan.py binds the approved page to this plan.md
    blocks = skill_blocks(rows, ledger)

    old = re.compile(r"^## Blocks considered\n\s*(?:\|.*\n?)+", re.M)  # a plan in the older layout
    fold = "\n<details>\n<summary>How it runs (for the agent)</summary>\n"
    if old.search(text):
        text = old.sub(lambda _: blocks, text, count=1)
    elif fold in text and "\n</details>" in text[text.index(fold):]:
        # The skill blocks are plumbing, so they go in the fold; a short list of the steps stays above it.
        end = text.index("\n</details>", text.index(fold))
        text = text[:end] + f"\n{blocks}" + text[end:]
        names = [re.sub(r"^###\s*(?:\S+ · )?", "", brief.split("\n", 1)[0]) for brief in briefs(text).values()]
        if names:
            short = "## Steps in short\n\n" + "".join(f"{i}. {name}\n" for i, name in enumerate(names, 1))
            text = text.replace(fold, f"\n{short}{fold}", 1)
    else:
        text = f"{text}\n{blocks}"

    body = dress(convert(text))
    title = re.search(r"<h1[^>]*>(.*?)</h1>", body)
    body = body.replace(title[0], "", 1) if title else body
    body = re.sub(r"^\s*<p>(Preset: [^<]*)</p>", r'<p class="muted">\1</p>', body)
    lede = re.search(r"(?:^|\n)\s*<p>(.*?)</p>", body.split("<h2", 1)[0])  # a top-level paragraph, not one in a diagram
    body = body.replace(lede[0], "", 1) if lede else body
    nxt = re.search(r"<p>(Next action: .*?)</p>", body.split("<h2", 1)[0])  # under the title, so the owner sees it first
    body = body.replace(nxt[0], "", 1) if nxt else body

    nav = "".join(f'<a href="#{i}">{t}</a>' for i, t in re.findall(r'<h2 id="([^"]+)">(.*?)</h2>', body))
    stats = [(len(re.findall(r"^### Block", text, re.M)), "facts"), (len(briefs(text)), "steps"),
             (sum(s == "Chosen" for s, _ in ledger.values()), "skill blocks used"),
             (sum(s == "Offered" for s, _ in ledger.values()), "skill blocks offered")]
    strip = "".join(f'<div class="card stat"><b>{n}</b><span>{label}</span></div>' for n, label in stats if n)
    legend = ('<div class="legend"><span style="--c:var(--block)">fact</span><span style="--c:var(--step)">step</span>'
              '<span style="--c:var(--warn)">still to check</span></div>')

    heading = title[1] if title else "Plan"
    return ('<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,'
            f'initial-scale=1"><meta name="plan-md-sha256" content="{digest}"><title>{re.sub("<[^>]+>", "", heading)}</title><style>{CSS}</style></head><body><main>'
            f'<nav>{nav}<button class="toggle" title="light or dark" onclick="const r=document.documentElement;'
            "r.dataset.theme=(r.dataset.theme||(matchMedia('(prefers-color-scheme: dark)').matches?'dark':'light'))==='dark'"
            "?'light':'dark'\">◐</button></nav>"
            f'<h1>{heading}</h1>{f"""<p class="lede">{lede[1]}</p>""" if lede else ""}{f"<p>{nxt[1]}</p>" if nxt else ""}<div class="strip">{strip}</div>'
            f"{legend}{body}</main><script>{(ASSETS / 'pele.global.js').read_text(encoding='utf-8')}</script>"
            "<script>document.querySelectorAll('.chart').forEach(c=>pele.mount(c,c.textContent))</script></body></html>\n")
