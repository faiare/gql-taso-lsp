//! 定義へ移動。

use gql_taso_lsp::declarations::declarations;
use gql_taso_lsp::index::summarize;
use gql_taso_lsp::resolve;
use serde_json::json;

use client::{Client, project};

#[allow(dead_code, reason = "一部の項目だけを使う")]
mod client;
mod support;

const SCHEMA: &str = "type Query { user(id: ID!): User }
type User { id: ID! role: Role }
extend type User { age: Int }
enum Role { ADMIN }
input Filter { role: Role }
directive @log(level: Int) on FIELD
";

/// カーソルの名前の宣言。`ファイル:行:その行の名前の前までの文字数` の形。
fn defined(source: &str) -> Vec<String> {
    let (text, offset) = support::cursor(source);
    let mut index = support::index(&[("schema.graphql", SCHEMA)]);
    let tree = support::parse(&text);
    let path = support::path("q.graphql");
    index.set(&path, summarize(&tree));
    let schema = index.schema(&path);
    let found = resolve::at(&tree, schema, offset).unwrap();
    let places = declarations(found.symbol, &path, &tree, schema);
    let places = places.iter().map(|place| {
        let name = place.path.file_name().unwrap().to_str().unwrap();
        let source = if name == "q.graphql" { &text } else { SCHEMA };
        let before = &source[..place.range.start as usize];
        let line = before.matches('\n').count();
        format!("{name}:{line}:{}", place.range.of(source))
    });
    places.collect()
}

#[test]
fn every_kind_of_name_leads_to_its_declaration() {
    for (source, expected) in [
        ("{ us$0er { id } }", "schema.graphql:0:user"),
        ("{ user(i$0d: 1) { id } }", "schema.graphql:0:id"),
        ("{ user { a$0ge } }", "schema.graphql:2:age"),
        ("fragment F on Us$0er { id }", "schema.graphql:1:User"),
        ("{ user @l$0og { id } }", "schema.graphql:5:log"),
        ("{ user @log(le$0vel: 1) { id } }", "schema.graphql:5:level"),
        (
            "query ($r: Role = AD$0MIN) { user { id } }",
            "schema.graphql:3:ADMIN",
        ),
        (
            "query ($f: Filter = {ro$0le: ADMIN}) { user { id } }",
            "schema.graphql:4:role",
        ),
        ("{ ...$0F }\nfragment F on User { id }", "q.graphql:1:F"),
        (
            "query A($a: ID) { a }\nquery B(\n$a: ID) { user(id: $$0a) { id } }",
            "q.graphql:2:a",
        ),
    ] {
        assert_eq!(defined(source), [expected], "{source}");
    }
    for source in ["{ no$0ne }", "{ user { __type$0name } }"] {
        assert!(defined(source).is_empty(), "{source}");
    }
}

#[test]
fn places_are_sent_in_the_form_the_client_accepts() {
    let query = "# あ\n{ user { id } }";
    let root = project("definition", &[("s.graphql", SCHEMA), ("q.graphql", query)]);
    let path = root.join("q.graphql");
    let mut client = Client::open(&root, &json!({}));
    assert_eq!(client.defined(&path, (1, 3)), [("s.graphql".into(), 0)]);
    assert_eq!(client.definition(&path, (0, 0)), json!(null));
    let links = json!({"textDocument": {"definition": {"linkSupport": true}}});
    let mut client = Client::open(&root, &links);
    let found = client.definition(&path, (1, 9));
    assert_eq!(found[0]["targetRange"]["start"]["line"], 1);
    assert_eq!(found[0]["originSelectionRange"]["start"]["character"], 9);
    // 初めからある型は、開いて見せられない。
    assert_eq!(
        client.definition(&root.join("s.graphql"), (1, 17)),
        json!([])
    );
}
