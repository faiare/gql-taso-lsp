//! 宣言を見せる文。

use gql_taso_lsp::describe::Describer;

mod support;
use support::{Files, index};

#[test]
fn declarations_are_written_on_one_line() {
    let source = "type A {
  \"\"\"
  説明。
    続き。
  \"\"\"
  a(b: [Int!] = [
    1, 2
  ], c: ID!): [A!]!
  \"\" d: Int
}";
    let files = [("s.graphql", source)];
    let index = index(&files);
    let files = Files::new(&files);
    let schema = index.schema(&support::path("s.graphql"));
    let describer = Describer::new(&files);
    let (path, field) = schema.field("A", "a").unwrap();
    let text = describer.field(path, field);
    assert_eq!(text, "a(b: [Int!] = [ 1, 2 ], c: ID!): [A!]!");
    let description = describer.description(path, field.description);
    assert_eq!(description.as_deref(), Some("説明。\n  続き。"));
    let (path, field) = schema.field("A", "d").unwrap();
    assert_eq!(describer.description(path, field.description), None);
    let string = schema.ty("String").unwrap().main();
    assert!(
        describer
            .description(&string.path, string.item.description)
            .is_some()
    );
}

/// フィクスチャは、どれも読めて、宣言が揃っている。
#[test]
fn fixtures_are_closed() {
    for name in ["blog", "lighthouse"] {
        let index = support::fixture(name);
        let (path, _) = index.files().next().unwrap();
        let schema = index.schema(path);
        assert!(schema.is_closed() && schema.ty("User").is_some(), "{name}");
    }
}
