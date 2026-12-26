//! 書きかけの引数の案内。

use gql_taso_lsp::completion::Request;
use gql_taso_lsp::signature::{Signature, signature};

use client::{Client, at as position, project};
use serde_json::{Value, json};

#[allow(dead_code, reason = "一部の項目だけを使う")]
mod client;
mod support;
use support::{Files, cursor, index, parse, path};

const SCHEMA: &str = r#"
"残す。"
directive @log("詳しさ。" level: Int = 1, to: String!) on FIELD
type Query {
  "探す。"
  user("番号。" id: ID!, by: [Filter!] = [], first: Int): User
  me: User
}
type User { friends(first: Int): [User!]! }
input Filter { a: Int }
"#;

fn at(source: &str) -> Option<Signature> {
    let (text, offset) = cursor(source);
    let files = [("q.graphql", &*text), ("schema.graphql", SCHEMA)];
    let index = index(&files);
    let path = path("q.graphql");
    signature(&Request {
        schema: index.schema(&path),
        sources: &Files::new(&files),
        path: &path,
        tree: &parse(&text),
        offset,
    })
}

#[test]
fn the_label_and_the_parameters_are_described() {
    let found = at("{ user($0) }").unwrap();
    let label = "user(id: ID!, by: [Filter!] = [], first: Int): User";
    assert_eq!(found.label, label);
    assert_eq!(found.description.as_deref(), Some("探す。"));
    let parameters = found.parameters.iter();
    let parameters: Vec<_> = parameters
        .map(|parameter| {
            (
                &label[parameter.range.clone()],
                parameter.description.as_deref(),
            )
        })
        .collect();
    let expected = [
        ("id: ID!", Some("番号。")),
        ("by: [Filter!] = []", None),
        ("first: Int", None),
    ];
    assert_eq!(parameters, expected);
    let found = at("{ me @log($0) }").unwrap();
    assert_eq!(found.label, "@log(level: Int = 1, to: String!)");
    assert_eq!(found.description.as_deref(), Some("残す。"));
}

/// 順でなく、名前で決まる。
#[test]
fn the_name_decides_the_active_parameter() {
    for (source, active, next) in [
        ("{ user($0", None, Some(0)),
        ("{ user(first$0) }", Some(2), Some(0)),
        ("{ user(fir$0) }", None, Some(0)),
        ("{ user(first: $0", Some(2), Some(0)),
        ("{ user(first: 1$0) }", Some(2), Some(0)),
        ("{ user(first: 1, id: \"a$0b\") }", Some(0), Some(1)),
        ("{ user(first: 1, id: 1, $0) }", None, Some(1)),
        ("{ user(first: 1, $0 id: 1) }", None, Some(1)),
        ("{ user(by: [{a: $0}]) }", Some(1), Some(0)),
        ("{ user(id: 1, by: 1, first$0: 1) }", Some(2), None),
        ("{ user(nope: $0) }", None, Some(0)),
    ] {
        let found = at(source).unwrap_or_else(|| panic!("{source}"));
        assert_eq!((found.active, found.next), (active, next), "{source}");
    }
}

#[test]
fn the_innermost_call_is_shown() {
    let label = |source| at(source).map(|found| found.label);
    let friends = Some("friends(first: Int): [User!]!".to_owned());
    assert_eq!(label("{ user(id: 1) { friends(first: $0"), friends);
    for source in [
        "{ user$0(id: 1) }",
        "{ user(id: 1)$0 }",
        "{ user(id: 1) { $0 } }",
        "{ me($0) }",
        "{ nope($0) }",
        "type A { a($0) }",
    ] {
        assert_eq!(label(source), None, "{source}");
    }
}

/// 相手の宣言したものだけを使う。
#[test]
fn the_answer_follows_the_capabilities() {
    let schema = "type Query {\n  \"説明。\"\n  a(b: String = \"😀\", c: Int): Int\n}";
    let root = project("signature", &[("schema.graphql", schema)]);
    let path = root.join("q.graphql");
    let text = "{ a(b: 1, ) }";
    let ask = |declared: Value, column: usize| {
        let declared = json!({"textDocument": {"signatureHelp": {
            "signatureInformation": declared,
        }}});
        let mut client = Client::open(&root, &declared);
        client.did_open(&path, text);
        client.request("textDocument/signatureHelp", &position(&path, 0, column))
    };
    let found = ask(json!({}), 7);
    let signature = &found["signatures"][0];
    assert_eq!(signature["label"], "a(b: String = \"😀\", c: Int): Int");
    assert_eq!(
        signature["parameters"],
        json!([{"label": "b: String = \"😀\""}, {"label": "c: Int"}])
    );
    let description = json!({"kind": "plaintext", "value": "説明。"});
    assert_eq!(signature["documentation"], description);
    assert_eq!(found["activeParameter"], 0);
    assert!(signature.get("activeParameter").is_none());
    // 引数の名前を書いていない所では、次に書く引数。
    assert_eq!(ask(json!({}), 10)["activeParameter"], 1);

    let declared = json!({
        "documentationFormat": ["markdown"],
        "parameterInformation": {"labelOffsetSupport": true},
        "activeParameterSupport": true,
        "noActiveParameterSupport": true,
    });
    let found = ask(declared.clone(), 7);
    let signature = &found["signatures"][0];
    // UTF-16 で数える。
    assert_eq!(
        signature["parameters"],
        json!([{"label": [2, 18]}, {"label": [20, 26]}])
    );
    assert_eq!(signature["documentation"]["kind"], "markdown");
    assert_eq!(signature["activeParameter"], 0);
    let found = ask(declared.clone(), 10);
    assert_eq!(
        found["signatures"][0].get("activeParameter"),
        Some(&Value::Null)
    );
    assert_eq!(found.get("activeParameter"), Some(&Value::Null));
    assert!(ask(declared, 1).is_null());
}
