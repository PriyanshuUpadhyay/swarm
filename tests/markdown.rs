#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use serde_json::json;
use swarm::view::transcript::markdown::display::{Align, Block, Inline, display};

fn text(value: &str) -> Inline {
    Inline::Text(value.into())
}

fn paragraph(value: &str) -> Block {
    Block::Paragraph(vec![text(value)])
}

fn list(start: Option<u32>, tight: bool, items: &[&str]) -> Block {
    Block::List {
        ordered: start.is_some(),
        start,
        tight,
        items: items.iter().map(|item| vec![paragraph(item)]).collect(),
    }
}

fn link(label: &str, url: &str) -> Inline {
    Inline::Link {
        url: url.into(),
        title: None,
        children: vec![text(label)],
    }
}

#[test]
fn markdown_builds_the_display_tree() {
    let table = "| a | b |\n|---|:-:|\n| 1 | *2* |";
    // From a real chair reply (cd934f25): a wrong count used to swallow the next file.
    let multi_file_diff = concat!(
        "--- a.ts\n+++ a.ts\n@@ -102,7 +102,7 @@\n export function make(\n",
        "-    old: A,\n+    old: B,\n--- b.ts\n+++ b.ts\n",
        "-import type { A } from \"x\";\n@@\n-    const a = {} as A;\n+    const a = { b: 1 };\n"
    );
    let deletion_diff =
        "@@ -1,1 +1,1 @@\n keep\n-<script>x</script>\n+new\n-gone\n@@ -9,1 +9,1 @@\n-late\n";
    let multi_file_fence = format!("```diff\n{multi_file_diff}```");
    let deletion_fence = format!("```diff\n{deletion_diff}```");
    let too_deep = format!("{}x", "> ".repeat(99));

    let cases = [
        ("paragraph", "alpha", Ok(vec![paragraph("alpha")])),
        (
            "emphasis and strong",
            "*em* **strong**",
            Ok(vec![Block::Paragraph(vec![
                Inline::Emphasis(vec![text("em")]),
                text(" "),
                Inline::Strong(vec![text("strong")]),
            ])]),
        ),
        (
            "strikethrough",
            "~~stale~~",
            Ok(vec![Block::Paragraph(vec![Inline::Delete(vec![text(
                "stale",
            )])])]),
        ),
        (
            "inline code",
            "`a < b`",
            Ok(vec![Block::Paragraph(vec![Inline::Code("a < b".into())])]),
        ),
        (
            "safe link with a decoded destination",
            "[doc](<https://bücher.example/a b>)",
            Ok(vec![Block::Paragraph(vec![link(
                "doc",
                "https://bücher.example/a b",
            )])]),
        ),
        (
            "unsafe scheme stays text",
            "[bad](javascript:void)",
            Ok(vec![paragraph("[bad](javascript:void)")]),
        ),
        (
            "local file URI becomes a link while remote file authority stays text",
            "[agy.rs](file:///Users/a/src/agy.rs#L10-L20) [net](file://host/share)",
            Ok(vec![Block::Paragraph(vec![
                link("agy.rs", "file:///Users/a/src/agy.rs#L10-L20"),
                text(" [net](file://host/share)"),
            ])]),
        ),
        (
            "reference link",
            "[read][docs]\n\n[docs]: https://example.test/docs",
            Ok(vec![Block::Paragraph(vec![link(
                "read",
                "https://example.test/docs",
            )])]),
        ),
        (
            "autolink",
            "https://example.test/path",
            Ok(vec![Block::Paragraph(vec![link(
                "https://example.test/path",
                "https://example.test/path",
            )])]),
        ),
        (
            "heading",
            "## Topic",
            Ok(vec![Block::Heading {
                depth: 2,
                children: vec![text("Topic")],
            }]),
        ),
        (
            "tight bullets",
            "- a\n- b",
            Ok(vec![list(None, true, &["a", "b"])]),
        ),
        (
            "loose bullets",
            "- a\n\n- b",
            Ok(vec![list(None, false, &["a", "b"])]),
        ),
        (
            "tight numbers",
            "3. a\n4. b",
            Ok(vec![list(Some(3), true, &["a", "b"])]),
        ),
        (
            "loose numbers",
            "3. a\n\n4. b",
            Ok(vec![list(Some(3), false, &["a", "b"])]),
        ),
        (
            "task list markers stay visible",
            "- [x] done\n- [ ] next",
            Ok(vec![list(None, true, &["[x] done", "[ ] next"])]),
        ),
        (
            "table",
            table,
            Ok(vec![Block::Table {
                source: table.into(),
                align: vec![Align::None, Align::Center],
                head: vec![vec![text("a")], vec![text("b")]],
                rows: vec![vec![
                    vec![text("1")],
                    vec![Inline::Emphasis(vec![text("2")])],
                ]],
            }]),
        ),
        (
            "code fence",
            "```rust extra\nx\n```",
            Ok(vec![Block::Code {
                label: Some("rust".into()),
                text: "x\n".into(),
                diff: None,
            }]),
        ),
        (
            "diff fence keeps both files after a hunk recount",
            multi_file_fence.as_str(),
            Ok(vec![Block::Code {
                label: Some("diff".into()),
                text: multi_file_diff.into(),
                diff: Some(json!({
                    "lines": [
                        {"kind":"meta", "text":"--- a.ts"},
                        {"kind":"meta", "text":"+++ a.ts"},
                        {"kind":"hunk", "text":"@@ -102,2 +102,2 @@"},
                        {"kind":"ctx", "text":"export function make(", "old":102, "new":102},
                        {"kind":"del", "text":"    old: A,", "old":103},
                        {"kind":"add", "text":"    old: B,", "new":103},
                        {"kind":"meta", "text":"--- b.ts"},
                        {"kind":"meta", "text":"+++ b.ts"},
                        {"kind":"hunk", "text":"@@ -1,1 +1,0 @@"},
                        {"kind":"del", "text":"import type { A } from \"x\";", "old":1},
                        {"kind":"hunk", "text":"@@ -2,1 +1,1 @@"},
                        {"kind":"del", "text":"    const a = {} as A;", "old":2},
                        {"kind":"add", "text":"    const a = { b: 1 };", "new":1}
                    ],
                    "split": [{"h":2}, {"l":3,"r":3}, {"l":4,"r":5},
                              {"h":8}, {"l":9,"r":null}, {"h":10}, {"l":11,"r":12}]
                })),
            }]),
        ),
        (
            "diff fence recounts a deletion-only hunk",
            deletion_fence.as_str(),
            Ok(vec![Block::Code {
                label: Some("diff".into()),
                text: deletion_diff.into(),
                diff: Some(json!({
                    "lines": [
                        {"kind":"hunk", "text":"@@ -1,3 +1,2 @@"},
                        {"kind":"ctx", "text":"keep", "old":1, "new":1},
                        {"kind":"del", "text":"<script>x</script>", "old":2},
                        {"kind":"add", "text":"new", "new":2},
                        {"kind":"del", "text":"gone", "old":3},
                        {"kind":"hunk", "text":"@@ -9,1 +9,0 @@"},
                        {"kind":"del", "text":"late", "old":9}
                    ],
                    "split": [{"h":0}, {"l":1,"r":1}, {"l":2,"r":3},
                              {"l":4,"r":null}, {"h":5}, {"l":6,"r":null}]
                })),
            }]),
        ),
        (
            "block quote",
            "> quote",
            Ok(vec![Block::Blockquote(vec![paragraph("quote")])]),
        ),
        ("thematic break", "***", Ok(vec![Block::ThematicBreak])),
        (
            "line break",
            "alpha  \nbeta",
            Ok(vec![Block::Paragraph(vec![
                text("alpha"),
                Inline::Break,
                text("beta"),
            ])]),
        ),
        (
            "local image appears instead of literal Markdown",
            "See ![shot](/tmp/r/a.png) and ![doc](/tmp/r/a.txt)\n![b](/tmp/r/b.JPEG)",
            Ok(vec![Block::Paragraph(vec![
                text("See "),
                Inline::Image {
                    alt: "shot".into(),
                    path: "/tmp/r/a.png".into(),
                },
                text(" and ![doc](/tmp/r/a.txt)\n"),
                Inline::Image {
                    alt: "b".into(),
                    path: "/tmp/r/b.JPEG".into(),
                },
            ])]),
        ),
        (
            "raw HTML stays text",
            "<b>text</b>",
            Ok(vec![paragraph("<b>text</b>")]),
        ),
        ("nesting guard", too_deep.as_str(), Err("nesting")),
    ];
    for (name, source, expected) in cases {
        let actual = display(source)
            .map(|tree| tree.blocks)
            .map_err(|error| *error.rule_id);
        assert_eq!(actual, expected.map_err(str::to_owned), "{name}");
    }
}
