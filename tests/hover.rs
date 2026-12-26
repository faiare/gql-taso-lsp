//! ホバー。

use gql_taso_lsp::hover::{Hover, hover};
use gql_taso_lsp::locale::Locale;
use serde_json::{Value, json};

use client::{Client, at, project};

#[allow(dead_code, reason = "一部の項目だけを使う")]
mod client;
mod support;
use support::Project;

const SCHEMA: &str = r#""利用者。"
type User implements Node & Named {
  "番号。"
  id: ID!
  name(
    "長さ。"
    max: Int = 10
  ): String @deprecated(reason: "`id` を使う。")
  old: Int @deprecated
  role: Role
}
extend type User { friends(first: Int = 10, after: String, orderBy: Order = {by: NAME, direction: ASC}, query: String): [User!] }
interface Node { id: ID! }
interface Named { name(max: Int): String }
enum Role { "すべて。" ADMIN READER @deprecated }
input Order @oneOf { by: Role = ADMIN not: Order }
union Found = User | Post
scalar Date
"記録。"
directive @log(level: Int = 1) repeatable on FIELD | OBJECT
extend type Other { a: Int }
type Query { user(id: ID!): User find(order: Order): Found }
"#;

fn hovered(source: &str) -> Option<Hover> {
    let project = Project::new(&[("s.graphql", SCHEMA), ("q.graphql", source)]);
    hover(&project.origin(), project.offset, Locale::Japanese)
}

#[test]
fn declarations_are_shown_in_their_form() {
    for (source, expected, description) in [
        (
            "fragment F on U$0ser { id }",
            "type User implements Node & Named {
  id: ID!
  name(max: Int = 10): String @deprecated
  old: Int @deprecated
  role: Role
  friends(…): [User!]
}",
            Some("利用者。"),
        ),
        ("{ us$0er { id } }", "Query.user(id: ID!): User", None),
        ("{ $0me: user { id } }", "Query.user(id: ID!): User", None),
        ("{ user { i$0d } }", "User.id: ID!", Some("番号。")),
        (
            "{ user { fri$0ends { id } } }",
            "User.friends(
  first: Int = 10
  after: String
  orderBy: Order = {by: NAME, direction: ASC}
  query: String
): [User!]",
            None,
        ),
        (
            "{ user { name(m$0ax: 1) } }",
            "User.name(max: Int = 10)",
            Some("長さ。"),
        ),
        (
            "{ user @l$0og { id } }",
            "directive @log(level: Int = 1) repeatable on FIELD | OBJECT",
            Some("記録。"),
        ),
        (
            "{ user @log(le$0vel: 1) { id } }",
            "@log(level: Int = 1)",
            None,
        ),
        (
            "{ find(order: {by: AD$0MIN}) { a } }",
            "Role.ADMIN",
            Some("すべて。"),
        ),
        (
            "{ find(order: {b$0y: ADMIN}) { a } }",
            "Order.by: Role = ADMIN",
            None,
        ),
        (
            "query ($a: Or$0der) { a }",
            "input Order @oneOf {\n  by: Role = ADMIN\n  not: Order\n}",
            None,
        ),
        (
            "query ($a: Ro$0le) { a }",
            "enum Role {\n  ADMIN\n  READER @deprecated\n}",
            None,
        ),
        ("query ($a: Da$0te) { a }", "scalar Date", None),
        (
            "fragment F on Fo$0und { a }",
            "union Found = User | Post",
            None,
        ),
        (
            "fragment F on Ot$0her { a }",
            "extend type Other {\n  a: Int\n}",
            None,
        ),
        (
            "{ ...$0F } \"部品。\" fragment F on User { id }",
            "fragment F on User",
            Some("部品。"),
        ),
        (
            "\"探す。\" query Q$0($a: [Int!]! = [\n1], $b: ID @log) { a }",
            "query Q($a: [Int!]! = [ 1], $b: ID)",
            Some("探す。"),
        ),
        (
            "query ($a: [ID!] = [1]) { user(id: $$0a) { id } }",
            "$a: [ID!] = [1]",
            None,
        ),
        // 操作のキーワードと、短い書き方の始まりでは、ルートの型。
        (
            "$0{ user { id } }",
            "type Query {\n  user(id: ID!): User\n  find(order: Order): Found\n}",
            None,
        ),
        (
            "que$0ry Q { user { id } }",
            "type Query {\n  user(id: ID!): User\n  find(order: Order): Found\n}",
            None,
        ),
    ] {
        let found = hovered(source).unwrap_or_else(|| panic!("{source}"));
        assert_eq!(found.code, expected, "{source}");
        assert_eq!(found.description.as_deref(), description, "{source}");
        assert!(found.files.is_empty() || expected.starts_with("extend"));
    }
    for source in [
        "{ no$0ne }",
        "{ user { id }$0 }",
        "{ user(id: $$0a) }",
        "mut$0ation { a }",
    ] {
        assert_eq!(hovered(source), None, "{source}");
    }
}

#[test]
fn deprecation_is_told() {
    let reason = |source| hovered(source).unwrap().deprecated;
    assert_eq!(
        reason("{ user { na$0me } }").as_deref(),
        Some("`id` を使う。")
    );
    assert_eq!(reason("{ user { ol$0d } }").as_deref(), Some(""));
    assert_eq!(reason("{ user { i$0d } }"), None);
}

/// 書かれないフィールドと、初めからある型。
#[test]
fn builtin_declarations_have_descriptions() {
    for (source, code, description) in [
        (
            "{ __type$0name }",
            "Query.__typename: String!",
            "The name of the object type.",
        ),
        (
            "{ __sch$0ema { types { name } } }",
            "Query.__schema: __Schema!",
            "The schema of this service.",
        ),
        (
            "query ($a: I$0D) { a }",
            "scalar ID",
            "A unique identifier. It is",
        ),
        (
            "{ user @sk$0ip(if: true) { id } }",
            "directive @skip(if: Boolean!) on FIELD | FRAGMENT_SPREAD | INLINE_FRAGMENT",
            "Skips the",
        ),
    ] {
        let found = hovered(source).unwrap();
        assert_eq!(found.code, code);
        let written = found.description.unwrap();
        assert!(written.starts_with(description), "{written}");
        assert!(found.files.is_empty());
    }
}

#[test]
fn large_types_are_shortened() {
    let names = |mark: &str| {
        let names = (0..30).map(|at| format!("{mark}Name{at}"));
        names.collect::<Vec<_>>()
    };
    let project = Project::new(&[(
        "s.graphql",
        &format!("enum $0E {{ {} }}", names("").join(" ")),
    )]);
    let found = hover(&project.origin(), project.offset, Locale::Japanese).unwrap();
    assert_eq!(found.code.lines().count(), 23);
    assert!(
        found.code.ends_with("  Name19\n  # ほか 10 件\n}"),
        "{}",
        found.code
    );
    let project = Project::new(&[(
        "s.graphql",
        &format!("union $0E = {}", names("").join(" | ")),
    )]);
    let found = hover(&project.origin(), project.offset, Locale::English).unwrap();
    assert!(
        found.code.starts_with("union E =\n  | Name0\n"),
        "{}",
        found.code
    );
    assert!(
        found.code.ends_with("\n  | Name19\n  # 10 more"),
        "{}",
        found.code
    );
}

/// 同じ名前の宣言が重なっていれば、違う形のものを並べ、ファイルを知らせる。
#[test]
fn repeated_declarations_are_listed() {
    let project = Project::new(&[
        ("a.graphql", "type A { x: Int }"),
        ("b.graphql", "type A { x: String }"),
        ("c.graphql", "\"説明。\" type A { \"x の説明。\" x: Int }"),
        ("q.graphql", "fragment F on A { $0x }"),
    ]);
    let found = hover(&project.origin(), project.offset, Locale::English).unwrap();
    assert_eq!(found.code, "A.x: Int\nA.x: String");
    assert_eq!(found.description.as_deref(), Some("x の説明。"));
    assert_eq!(found.files.len(), 3);
}

/// フラグメントの中の変数では、それを使う操作の宣言。
#[test]
fn variables_in_fragments_are_shown() {
    let project = Project::new(&[
        ("f.graphql", "fragment F on Query { a(x: $$0v) }"),
        ("a.graphql", "query A(\"初め。\" $v: Int) { ...F }"),
        (
            "b.graphql",
            "query B($v: Int = 1) { ...F }\nquery C($v: Int) { ...F }",
        ),
    ]);
    let found = hover(&project.origin(), project.offset, Locale::English).unwrap();
    assert_eq!(found.code, "$v: Int\n$v: Int = 1");
    assert_eq!(found.description.as_deref(), Some("初め。"));
    assert_eq!(found.files.len(), 2);
}

#[test]
fn the_form_follows_the_client() {
    let schema = "\"説明。\n\" type Query { a: Int }
extend type Query { \"\"\"
  ```js
  x
  \"\"\" b(x: String = \"```\"): Int @deprecated(reason: \"a を使う。\") }
";
    let files = [
        ("s.graphql", schema),
        ("t.graphql", "extend type Query { b: Int }"),
    ];
    let root = project("hover", &files);
    let path = root.join("s.graphql");
    let answer = |format: Value| {
        let declared = json!({"textDocument": {"hover": {"contentFormat": format}}});
        let mut client = Client::open(&root, &declared);
        let place = client::place(schema, "b(x");
        client.request("textDocument/hover", &at(&path, place.0, place.1))
    };
    let found = answer(json!(["markdown", "plaintext"]));
    assert_eq!(found["contents"]["kind"], "markdown");
    assert_eq!(
        found["contents"]["value"],
        "````graphql
Query.b(x: String = \"```\"): Int
Query.b: Int
````

**非推奨**: a を使う。

```js
x
```

宣言: `s.graphql`、`t.graphql`"
    );
    assert_eq!(found["range"]["end"]["character"], 7);
    for format in [json!([]), json!(["plaintext", "markdown"])] {
        let found = answer(format);
        assert_eq!(found["contents"]["kind"], "plaintext");
        let text = found["contents"]["value"].as_str().unwrap();
        assert!(text.starts_with("Query.b(x") && text.contains("\n\n非推奨: a を使う。"));
        assert!(text.ends_with("宣言: s.graphql、t.graphql"));
    }
}
