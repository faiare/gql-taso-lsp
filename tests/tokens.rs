//! 意味による色分け。

use serde_json::json;

use client::{Client, project, uri, write_file};
use gql_taso_lsp::tokens::{Modifiers, tokens};
use support::{index, parse, path};

#[allow(dead_code, reason = "一部の項目だけを使う")]
mod client;
mod support;

const SCHEMA: &str = "type Query { user(id: ID!, old: Int @deprecated): User }
type User implements Node { id: ID! nick: String @deprecated }
interface Node { id: ID! }
union Any = User
enum Color { RED BLUE @deprecated }
input Filter { color: Color }
scalar Date
directive @log(level: Color) on FIELD
";

/// `source` の名前と、その種類と修飾。
#[track_caller]
fn check(source: &str, expected: &[&str]) {
    let index = index(&[("schema.graphql", SCHEMA), ("q.graphql", source)]);
    let tree = parse(source);
    let found = tokens(&tree, index.schema(&path("q.graphql")));
    assert!(
        found
            .windows(2)
            .all(|pair| pair[0].range.end <= pair[1].range.start)
    );
    let shown = found.iter().map(|token| {
        let modifiers = [
            (Modifiers::DECLARATION, " declaration"),
            (Modifiers::DEPRECATED, " deprecated"),
            (Modifiers::DEFAULT_LIBRARY, " library"),
        ];
        let modifiers = modifiers.iter();
        let modifiers = modifiers.filter(|(modifier, _)| token.modifiers.contains(*modifier));
        let modifiers: String = modifiers.map(|(_, name)| *name).collect();
        let written = token.range.of(&tree.source);
        format!("{written} {:?}{modifiers}", token.kind)
    });
    assert_eq!(shown.collect::<Vec<_>>(), expected, "{source}");
}

#[test]
fn names_in_operations_have_kinds() {
    check(
        "query Q($c: Color = RED) { me: user(id: 1, old: 2) @log(level: $c) { nick ...F } }
fragment F on User { id @include(if: true) __typename }",
        &[
            "Q Function declaration",
            "$c Variable declaration",
            "Color Enum",
            "RED EnumMember",
            "me Property declaration",
            "user Property",
            "id Parameter",
            "old Parameter deprecated",
            "@log Decorator",
            "level Parameter",
            "$c Variable",
            "nick Property deprecated",
            "F Function",
            "F Function declaration",
            "User Type",
            "id Property",
            "@include Decorator library",
            "if Parameter library",
            "__typename Property library",
        ],
    );
}

#[test]
fn declarations_have_kinds() {
    check(
        "type A implements Node { id: ID! @deprecated b(c: Color): Any }
extend enum Color { GREEN }
input I { d: Date = 1 }
directive @x(y: Int) on FIELD
scalar S",
        &[
            "A Type declaration",
            "Node Interface",
            "id Property declaration deprecated",
            "ID Type library",
            "@deprecated Decorator library",
            "b Property declaration",
            "c Parameter declaration",
            "Color Enum",
            "Any Type",
            "Color Enum",
            "GREEN EnumMember declaration",
            "I Type declaration",
            "d Property declaration",
            "Date Type",
            "@x Decorator declaration",
            "y Parameter declaration",
            "Int Type library",
            "S Type declaration",
        ],
    );
}

#[test]
fn names_without_a_declaration_are_left_out() {
    check(
        "{ gone { id } user(nope: 1) @none(a: 1) { ...G } } type B { c: Gone }",
        &[
            "user Property",
            "B Type declaration",
            "c Property declaration",
        ],
    );
}

/// 届いた data の、行・列・長さ・種類・修飾。
fn decoded(answer: &serde_json::Value) -> Vec<[u64; 5]> {
    let data = answer["data"].as_array().unwrap().iter();
    let data: Vec<u64> = data.map(|value| value.as_u64().unwrap()).collect();
    let (mut line, mut start) = (0, 0);
    let tokens = data.chunks(5).map(|token| {
        if token[0] > 0 {
            start = 0;
        }
        line += token[0];
        start += token[1];
        [line, start, token[2], token[3], token[4]]
    });
    tokens.collect()
}

#[test]
fn only_declared_kinds_are_sent() {
    let source = "type Query { a: Int }\n# あ\ntype B { \"あ\" b: Query }\n";
    let root = project("tokens", &[("a.graphql", source)]);
    let path = root.join("a.graphql");
    let mut client = Client::start();
    let result = client.initialize(
        &root,
        &json!({"textDocument": {"semanticTokens": {
            "requests": {"full": true, "range": true},
            "formats": ["relative"],
            "tokenTypes": ["property", "class", "type"],
            "tokenModifiers": ["defaultLibrary", "static"],
        }}}),
    );
    let announced = &result["capabilities"]["semanticTokensProvider"];
    assert_eq!(
        announced["legend"],
        json!({"tokenTypes": ["type", "property"], "tokenModifiers": ["defaultLibrary"]})
    );
    client.did_open(&path, source);
    let document = json!({"uri": uri(&path)});
    let full = client.request(
        "textDocument/semanticTokens/full",
        &json!({"textDocument": document}),
    );
    let all = [
        [0, 5, 5, 0, 0],
        [0, 13, 1, 1, 0],
        [0, 16, 3, 0, 1],
        [2, 5, 1, 0, 0],
        [2, 13, 1, 1, 0],
        [2, 16, 5, 0, 0],
    ];
    assert_eq!(decoded(&full), all);
    let part = client.request(
        "textDocument/semanticTokens/range",
        &json!({"textDocument": document, "range": {
            "start": {"line": 0, "character": 17}, "end": {"line": 2, "character": 6},
        }}),
    );
    assert_eq!(decoded(&part), all[2..4]);

    // 何も宣言していない相手には、知らせない。
    let mut client = Client::start();
    let result = client.initialize(&root, &json!({}));
    assert!(
        result["capabilities"]
            .get("semanticTokensProvider")
            .is_none()
    );
}

#[test]
fn colors_are_asked_again_when_the_index_changes() {
    let root = project("tokens_refresh", &[("a.graphql", "type A { a: Int }")]);
    let mut client = Client::open(
        &root,
        &json!({"workspace": {"semanticTokens": {"refreshSupport": true}}}),
    );
    let mut asked = || {
        let message = client.receive();
        assert_eq!(message["method"], "workspace/semanticTokens/refresh");
        client.write(&json!({"jsonrpc": "2.0", "id": message["id"], "result": null}).to_string());
    };
    asked();
    let path = root.join("b.graphql");
    write_file(&path, "type B { b: Int }");
    client.file_changed(&path, 1);
    let message = client.receive();
    assert_eq!(message["method"], "workspace/semanticTokens/refresh");
}
