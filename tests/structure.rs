//! 折りたたみと、選択範囲の拡大。

use serde_json::{Value, json};

use client::{Client, project, uri};
use gql_taso_lsp::folding::{Fold, FoldKind, folds};
use gql_taso_lsp::selection::ranges;
use support::{cursor, marked, parse};

#[allow(dead_code, reason = "一部の項目だけを使う")]
mod client;
mod support;

/// `source` の `«…»` が、始まりの順の `kinds` の折りたたみになる。
#[track_caller]
fn check_folds(source: &str, kinds: &[FoldKind]) {
    let marked = marked(source);
    let expected = marked.ranges.iter().zip(kinds);
    let expected: Vec<_> = expected
        .map(|(range, kind)| Fold {
            range: *range,
            kind: *kind,
        })
        .collect();
    assert_eq!(marked.ranges.len(), kinds.len());
    assert_eq!(folds(&parse(&marked.text)), expected, "{source}");
}

#[test]
fn groups_strings_and_comments_are_folded() {
    use FoldKind::{Comment, Description, Group, Members, String};
    check_folds(
        "«# a\n  # b»\n\n# c\nquery Q«(\n  $a: Int = 1\n)» «{\n  a«(b: «[\n1]», c: {d: 1})» «{\n b }»\n}» # e\n# f\n",
        &[Comment, Group, Group, Group, Group, Group],
    );
    check_folds(
        "«\"\"\"\nd\n\"\"\"»\ntype A «{\n  a«(\n b: Int = «\"\"\"\n\"\"\"»)»: Int\n}»\nunion U «=\n | A\n | B»",
        &[Description, Group, Group, String, Members],
    );
}

#[test]
fn unclosed_groups_are_not_folded() {
    check_folds(
        "type A {\n a: Int\n\ntype B «{\n b: Int\n}»",
        &[FoldKind::Group],
    );
    check_folds("type A { a: Int }\n\"\"\"\nabc", &[]);
}

/// `$0` から広げた範囲。内側から。
#[track_caller]
fn check_ranges(source: &str, expected: &[&str]) {
    let (text, offset) = cursor(source);
    let found = ranges(&parse(&text), &[offset]).remove(0);
    let shown: Vec<_> = found.iter().map(|range| range.of(&text)).collect();
    assert_eq!(shown, [expected, &[&*text]].concat(), "{source}");
}

#[test]
fn selections_grow_from_names_to_the_file() {
    check_ranges(
        "# x\nquery { a(b: {c$0c: 1}) { d } e }",
        &[
            "cc",
            "cc: 1",
            "{cc: 1}",
            "b: {cc: 1}",
            "(b: {cc: 1})",
            "a(b: {cc: 1}) { d }",
            "a(b: {cc: 1}) { d } e",
            "{ a(b: {cc: 1}) { d } e }",
            "query { a(b: {cc: 1}) { d } e }",
        ],
    );
    check_ranges(
        "type A { a$0(b: Int): [Int!] } ",
        &[
            "a",
            "a(b: Int): [Int!]",
            "{ a(b: Int): [Int!] }",
            "type A { a(b: Int): [Int!] }",
        ],
    );
    check_ranges(
        "union U = Ab$0 | B ",
        &["Ab", "= Ab | B", "union U = Ab | B"],
    );
    check_ranges("type A { a: Int } $0", &[]);
    check_ranges("type A { a: Int }\n# ab$0c\n", &["# abc"]);
    check_ranges(
        "type A { a: Int$0# c\n}\n",
        &[
            "Int",
            "a: Int",
            "a: Int# c",
            "{ a: Int# c\n}",
            "type A { a: Int# c\n}",
        ],
    );
}

/// どこにカーソルがあっても、内側から外側へ、広くなっていく。
#[test]
fn every_place_has_nested_ranges() {
    let kitchen_sink = include_str!("fixtures/syntax/kitchen_sink.graphql");
    for source in [
        kitchen_sink,
        "query Q($a: [",
        "type A { a(b: \"",
        "{ a(b: {",
        "",
        "あ { あ",
    ] {
        let tree = parse(source);
        for (at, _) in source.char_indices().chain([(source.len(), ' ')]) {
            let offset = u32::try_from(at).unwrap();
            let found = ranges(&tree, &[offset]).remove(0);
            assert!(found.iter().all(|range| range.touches(offset)), "{at}");
            for pair in found.windows(2) {
                assert!(
                    pair[1].contains_range(pair[0]) && pair[0] != pair[1],
                    "{at}: {found:?}"
                );
            }
        }
    }
}

const SOURCE: &str = "\"\"\"
あ
\"\"\"
type A {
  a(
    b: Int
  ): Int
}
query Q($a: Int
) { a(b: {
  c: 1 }) {
    d
  }
}
";

fn answered(name: &str, folding: &Value) -> Vec<Value> {
    let root = project(name, &[("a.graphql", SOURCE)]);
    let path = root.join("a.graphql");
    let mut client = Client::open(&root, &json!({"textDocument": {"foldingRange": folding}}));
    client.did_open(&path, SOURCE);
    let document = json!({"textDocument": {"uri": uri(&path)}});
    let found = client.request("textDocument/foldingRange", &document);
    found.as_array().unwrap().clone()
}

#[test]
fn folds_follow_the_client() {
    let lines = |folds: &[Value]| -> Vec<(u64, u64)> {
        let folds = folds.iter();
        folds
            .map(|fold| {
                (
                    fold["startLine"].as_u64().unwrap(),
                    fold["endLine"].as_u64().unwrap(),
                )
            })
            .collect()
    };
    let found = answered("folds", &json!({}));
    assert_eq!(
        found[0],
        json!({
            "startLine": 0, "startCharacter": 3, "endLine": 2, "endCharacter": 0, "kind": "comment",
        })
    );
    assert_eq!(
        lines(&found),
        [
            (0, 2),
            (3, 7),
            (4, 6),
            (8, 9),
            (9, 13),
            (9, 10),
            (9, 10),
            (10, 12)
        ]
    );

    // 閉じる括弧の行は残り、同じ行から始まるものは 1 つだけ。
    let found = answered("folds_lines", &json!({"lineFoldingOnly": true}));
    assert!(
        found
            .iter()
            .all(|fold| fold.get("startCharacter").is_none())
    );
    assert_eq!(lines(&found), [(0, 2), (3, 6), (4, 5), (9, 12), (10, 11)]);

    let found = answered("folds_limit", &json!({"rangeLimit": 2}));
    assert_eq!(lines(&found), [(3, 7), (9, 13)]);
}

#[test]
fn selections_are_answered_in_the_order_of_positions() {
    let root = project("selection", &[("a.graphql", SOURCE)]);
    let path = root.join("a.graphql");
    let mut client = Client::open(&root, &json!({}));
    client.did_open(&path, SOURCE);
    let at = |line: u32, character: u32| json!({"line": line, "character": character});
    let found = client.request(
        "textDocument/selectionRange",
        &json!({"textDocument": {"uri": uri(&path)}, "positions": [at(11, 5), at(3, 5), at(99, 0)]}),
    );
    assert_eq!(
        found[0]["range"],
        json!({"start": at(11, 4), "end": at(11, 5)})
    );
    assert_eq!(
        found[1]["range"],
        json!({"start": at(3, 5), "end": at(3, 6)})
    );
    assert!(found[2].get("parent").is_none());
}
