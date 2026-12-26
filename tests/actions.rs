//! 誤りの直し方。

use std::sync::atomic::AtomicBool;

use gql_taso_lsp::actions::{Action, find};
use gql_taso_lsp::diagnostics::Target;
use gql_taso_lsp::locale::Locale;
use gql_taso_lsp::sources::Sources as _;
use gql_taso_lsp::text::TextRange;

mod support;

const SCHEMA: &str = "type Query { user(id: ID!, role: Role): User save(input: Input!, on: Boolean!): Boolean node: Node tags: [Tag] tagged(by: [ID!]): Tag }
interface Node { id: ID! name(short: Boolean = true): String }
type User { id: ID! name: String friend: User }
type Tag { label: String }
enum Role { ADMIN MEMBER }
input Input { name: String! role: Role! count: Int }
";

/// `$0` にある誤りの直し方と、直した後の文。
fn actions(source: &str, locale: Locale) -> Vec<(Action, String)> {
    actions_in("a.graphql", source, locale)
}

fn actions_in(name: &str, source: &str, locale: Locale) -> Vec<(Action, String)> {
    let (text, offset) = support::cursor(source);
    let files = [(name, &*text), ("schema.graphql", SCHEMA)];
    let index = support::index(&files);
    let sources = support::Files::new(&files);
    let path = support::path(name);
    let tree = sources.tree(&path).unwrap();
    let target = Target {
        path: &path,
        tree: &tree,
        schema: index.schema(&path),
        sources: &sources,
    };
    let range = TextRange::new(offset, offset);
    let found = find(target, range, locale, &AtomicBool::new(false));
    let found = found.into_iter().map(|action| {
        let range = action.edit.range;
        let (before, after) = (&text[..range.start as usize], &text[range.end as usize..]);
        let edited = format!("{before}{}{after}", action.edit.text);
        (action, edited)
    });
    found.collect()
}

#[test]
fn certain_errors_can_be_repaired() {
    for (source, title, expected) in [
        (
            "{ us$0r(id: 1) { id } }",
            "Change to `user`",
            "{ user(id: 1) { id } }",
        ),
        (
            "{ user(id: 1, role: ADM$0N) { id } }",
            "Change to `ADMIN`",
            "{ user(id: 1, role: ADMIN) { id } }",
        ),
        (
            "query A($id: ID!) { user(id: $i$0dd) { id } }",
            "Change to `$id`",
            "query A($id: ID!) { user(id: $id) { id } }",
        ),
        ("{ us$0er { id } }", "Add `id`", "{ user(id: \"\") { id } }"),
        (
            "{ sa$0ve(on: true) }",
            "Add `input`",
            "{ save(on: true, input: { name: \"\", role: ADMIN }) }",
        ),
        ("{ user(id: 1$0) }", "", ""),
        (
            "{ us$0er(id: 1) }",
            "Add a selection",
            "{ user(id: 1) { id } }",
        ),
        ("{ ta$0gs }", "Add a selection", "{ tags { __typename } }"),
        (
            "query A($id: ID, $$0b: Int) { tagged(by: [$id]) { label } }",
            "Remove `$b`",
            "query A($id: ID) { tagged(by: [$id]) { label } }",
        ),
        (
            "query A($$0b: Int, $id: ID!) { user(id: $id) { id } }",
            "Remove `$b`",
            "query A($id: ID!) { user(id: $id) { id } }",
        ),
        (
            "query A( $$0b: Int = 1, ) { tags { label } }",
            "Remove `$b`",
            "query A { tags { label } }",
        ),
        (
            "query A($id: ID) { user(id: $$0id) { id } }",
            "Make the variable non-null",
            "query A($id: ID!) { user(id: $id) { id } }",
        ),
        (
            "type Post implements No$0de {\n  title: String\n}",
            "Add the missing fields `id`, `name`",
            "type Post implements Node {\n  title: String\n  id: ID!\n  name(short: Boolean = true): String\n}",
        ),
        (
            "type Post implements No$0de {\n  id: ID! # 番号\n}",
            "Add the missing fields `name`",
            "type Post implements Node {\n  id: ID! # 番号\n  name(short: Boolean = true): String\n}",
        ),
        (
            "type Post implements No$0de { id: ID! }",
            "Add the missing fields `name`",
            "type Post implements Node { id: ID!, name(short: Boolean = true): String }",
        ),
    ] {
        let found = actions(source, Locale::English);
        let found: Vec<(&str, &str)> = found
            .iter()
            .map(|(action, edited)| (&*action.title, &**edited))
            .collect();
        if title.is_empty() {
            assert_eq!(found, [], "{source}");
        } else {
            assert_eq!(found, [(title, expected)], "{source}");
        }
    }
}

#[test]
fn a_choice_is_not_preferred() {
    let found = actions("{ user(id: 1) { nam$0 } }", Locale::Japanese);
    assert_eq!(found[0].0.title, "`name` に置き換える");
    assert!(found[0].0.is_only);
    let found = actions(
        "query A($first: ID!, $firsts: ID!) { user(id: $fir$0st1) { id } }",
        Locale::English,
    );
    assert_eq!(found.len(), 2);
    assert!(found.iter().all(|(action, _)| !action.is_only));
}

/// TypeScript などの文字列を壊す編集は、しない。
#[test]
fn repairs_stay_inside_embedded_documents() {
    let edited = |source: &str| -> Vec<String> {
        let found = actions_in("a.ts", source, Locale::English).into_iter();
        found.map(|(_, edited)| edited).collect()
    };
    assert_eq!(
        edited("const a = gql`{ us$0r(id: 1) { id } }`;"),
        ["const a = gql`{ user(id: 1) { id } }`;"]
    );
    assert_eq!(
        edited("const a = gql`query A($id: ID!) { user(id: $i$0dd) { id } }`;"),
        ["const a = gql`query A($id: ID!) { user(id: $id) { id } }`;"]
    );
    // テンプレートなら、引用符を書ける。
    assert_eq!(
        edited("const a = gql`{ us$0er { id } }`;"),
        ["const a = gql`{ user(id: \"\") { id } }`;"]
    );
    assert_eq!(
        edited("const a = gql(\"{ us$0er { id } }\");"),
        [] as [String; 0]
    );
    // 閉じる囲みと同じ行。
    assert_eq!(
        edited("const a = gql`\n  type Post implements No$0de {\n    id: ID! }`;"),
        [
            "const a = gql`\n  type Post implements Node {\n    id: ID!\n    name(short: Boolean = true): String }`;"
        ]
    );
}
