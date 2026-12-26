//! 書きかけの引数の案内。

use gql_taso_lsp::completion::Request;
use gql_taso_lsp::signature::{Signature, signature};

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
