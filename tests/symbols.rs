//! ファイルのアウトラインと、索引からの宣言の検索。

use std::fmt::Write as _;
use std::fs;
use std::sync::atomic::AtomicBool;

use serde_json::{Value, json};

use client::{Client, project, uri};
use gql_taso_lsp::symbols::outline::{Item, outline};
use gql_taso_lsp::symbols::search::search;
use support::{index, parse};

#[allow(dead_code, reason = "一部の項目だけを使う")]
mod client;
mod support;

/// 1 行に 1 つずつの、種類・名前・補足・名前の範囲の文字。
fn describe(source: &str, items: &[Item], depth: usize, written: &mut String) {
    for item in items {
        assert!(item.range.contains_range(item.name_range), "{}", item.name);
        let indent = "  ".repeat(depth);
        let detail = item.detail.as_deref().unwrap_or("-");
        let mark = if item.is_deprecated { " x" } else { "" };
        let name = item.name_range.of(source);
        writeln!(
            written,
            "{indent}{:?} {} | {detail} | {name}{mark}",
            item.kind, item.name
        )
        .unwrap();
        for child in &item.children {
            assert!(item.range.contains_range(child.range), "{}", child.name);
        }
        describe(source, &item.children, depth + 1, written);
    }
}

#[track_caller]
fn check(source: &str, expected: &str) {
    let mut written = String::new();
    describe(source, &outline(&parse(source)), 0, &mut written);
    assert_eq!(written, expected, "{source}");
}

#[test]
fn the_outline_follows_the_source() {
    check(
        "schema { query: Q }
\"d\" type Q implements N { a(b: Int): [Int ! ]! c: Int @deprecated }
extend enum E { X }
input I { i: Int = 1 }
union U = Q
directive @d(a: Int) on FIELD
query Show($a: Int) { x: a { deep } ...F ... on Q { a } ... { a } }
{ a }
fragment F on Q { a }",
        "Schema schema | - | schema
  Field query | Q | query
Object Q | type | Q
  Field a | [Int ! ]! | a
  Field c | Int | c x
Enum E | extend enum | E
  EnumValue X | - | X
Input I | input | I
  Field i | Int | i
Union U | union | U
Directive @d | directive | d
Operation Show | query | Show
  Selection x | - | x
  Selection ...F | - | F
  Selection ... on Q | - | Q
  Selection ... | - | ...
Operation query | - | {
  Selection a | - | a
Fragment F | on Q | F
  Selection a | - | a
",
    );
}

#[test]
fn unfinished_declarations_are_listed_when_named() {
    check(
        "type { a: Int }\ntype B { b: }\nquery",
        "Field a | Int | a
Object B | type | B
  Field b | - | b
Operation query | - | query
",
    );
}

fn found(files: &[(&str, &str)], query: &str) -> Vec<String> {
    let index = index(files);
    let found = search(&index, query, &AtomicBool::new(false)).unwrap();
    let shown = found.iter().map(|declared| {
        let container = declared.container.map(|name| format!("{name}."));
        format!("{}{}", container.unwrap_or_default(), declared.name)
    });
    shown.collect()
}

#[test]
fn names_are_found_by_a_part() {
    let files = [
        (
            "a.graphql",
            "type User { userName: String } enum Kind { SUPERUSER }",
        ),
        (
            "b.graphql",
            "query user { a } fragment UserParts on User { a } extend type User { x: Int }",
        ),
        (
            "c.graphql",
            "directive @user on FIELD extend type Gone { y: Int }",
        ),
    ];
    assert_eq!(
        found(&files, "user"),
        [
            "user",
            "user",
            "User.userName",
            "User",
            "UserParts",
            "Kind.SUPERUSER"
        ]
    );
    assert_eq!(found(&files, "@USER"), ["user"]);
    // 定義のない型は、`extend` の所を答える。
    assert_eq!(found(&files, "gone"), ["Gone"]);
    assert!(found(&files, "none").is_empty());
}

#[test]
fn the_number_of_answers_is_limited() {
    let fields: String = (0..500).map(|n| format!("field{n}: Int ")).collect();
    let source = format!("type A {{ {fields} }}");
    let files = [("a.graphql", &*source)];
    let found = found(&files, "field");
    assert_eq!(found.len(), 200);
    assert_eq!(found[0], "A.field0");
    let index = index(&files);
    assert!(search(&index, "", &AtomicBool::new(true)).is_none());
}

const SOURCE: &str = "enum E {\n  \"あ\" A @deprecated\n}\n";

fn asked(name: &str, capabilities: &Value) -> (Value, Value) {
    let root = project(name, &[("a.graphql", SOURCE)]);
    let path = root.join("a.graphql");
    let mut client = Client::open(&root, capabilities);
    client.did_open(&path, SOURCE);
    let document = json!({"textDocument": {"uri": uri(&path)}});
    client.diagnostics(&path);
    let outline = client.request("textDocument/documentSymbol", &document);
    let search = client.request("workspace/symbol", &json!({"query": "a"}));
    (outline, search)
}

#[test]
fn symbols_take_the_form_the_client_accepts() {
    let kinds = json!({"valueSet": [10, 22]});
    let tags = json!({"valueSet": [1]});
    let (outline, found) = asked(
        "symbols_nested",
        &json!({
            "textDocument": {"documentSymbol": {
                "hierarchicalDocumentSymbolSupport": true, "symbolKind": kinds, "tagSupport": tags,
            }},
            "workspace": {"symbol": {"symbolKind": kinds, "tagSupport": tags}},
        }),
    );
    let member = &outline[0]["children"][0];
    assert_eq!(
        (&member["name"], &member["kind"]),
        (&json!("A"), &json!(22))
    );
    assert_eq!(member["tags"], json!([1]));
    assert_eq!(
        member["selectionRange"]["start"],
        json!({"line": 1, "character": 6})
    );
    assert_eq!(found[0]["kind"], 22);
    assert_eq!(found[0]["containerName"], "E");
    assert_eq!(found[0]["location"]["range"]["start"]["character"], 6);

    let (outline, found) = asked("symbols_flat", &json!({}));
    assert_eq!(outline.as_array().unwrap().len(), 2);
    assert_eq!(outline[1]["containerName"], "E");
    assert_eq!(
        (&outline[1]["kind"], &found[0]["kind"]),
        (&json!(14), &json!(14))
    );
}

#[test]
fn places_that_moved_on_the_disk_are_not_answered() {
    let root = project("symbols_moved", &[("a.graphql", "type Moved { a: Int }")]);
    let path = root.join("a.graphql");
    let mut client = Client::open(&root, &json!({}));
    client.diagnostics(&path);
    let query = json!({"query": "moved"});
    let count = |answer: Value| answer.as_array().unwrap().len();
    assert_eq!(count(client.request("workspace/symbol", &query)), 1);
    fs::write(&path, "# あ\ntype Moved { a: Int }").unwrap();
    assert_eq!(count(client.request("workspace/symbol", &query)), 0);
}
