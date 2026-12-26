//! 構文解析。壊れた入力からの回復を含む。

use std::time::Instant;

use gql_taso_lsp::syntax::ast::{Definition, Selection, SelectionSet};
use gql_taso_lsp::syntax::{ErrorKind, Expected, Language, MAX_DEPTH, Tree};

fn parse(source: &str) -> Tree {
    Tree::parse(source, Language::GraphQl)
}

/// 定義の、種類と名前と中身の名前。
fn outline(tree: &Tree) -> Vec<String> {
    fn set(tree: &Tree, node: Option<&SelectionSet>) -> String {
        let names = node.iter().flat_map(|set| &set.selections);
        let names = names.map(|selection| match selection {
            Selection::Field(field) => {
                let name = field.name.map_or("?", |name| tree.text(name)).to_owned();
                match &field.selection_set {
                    Some(inner) => name + &set(tree, Some(inner)),
                    None => name,
                }
            }
            Selection::Spread(spread) => {
                format!("...{}", spread.name.map_or("?", |name| tree.text(name)))
            }
            Selection::Inline(inline) => format!(
                "on {}{}",
                inline.type_condition.map_or("?", |name| tree.text(name)),
                set(tree, inline.selection_set.as_ref())
            ),
        });
        format!("{{{}}}", names.collect::<Vec<_>>().join(" "))
    }
    let name = |name: Option<_>| name.map_or("?", |name| tree.text(name));
    let definitions = tree.document.definitions.iter();
    definitions
        .map(|definition| match definition {
            Definition::Operation(node) => format!(
                "{} {}{}",
                node.kind.keyword(),
                name(node.name),
                set(tree, node.selection_set.as_ref())
            ),
            Definition::Fragment(node) => format!(
                "fragment {} on {}{}",
                name(node.name),
                name(node.type_condition),
                set(tree, node.selection_set.as_ref())
            ),
            Definition::Schema(node) => format!("schema {}", node.roots.len()),
            Definition::Type(node) => {
                let names = node.fields.iter().map(|field| field.name);
                let names = names.chain(node.inputs.iter().map(|input| input.name));
                let names = names.chain(node.values.iter().map(|value| value.name));
                let names = names.chain(node.members.iter().copied());
                let names: Vec<_> = names.map(|name| tree.text(name)).collect();
                format!(
                    "{} {} {}",
                    node.kind.keyword(),
                    name(node.name),
                    names.join(" ")
                )
            }
            Definition::Directive(node) => {
                format!("directive {} {}", name(node.name), node.locations.len())
            }
        })
        .collect()
}

fn errors(tree: &Tree) -> Vec<(&str, ErrorKind)> {
    let errors = tree.errors.iter();
    errors
        .map(|error| (error.range.of(&tree.source), error.kind))
        .collect()
}

#[test]
fn every_construct_is_read() {
    let source = r#"
"a query" query Q("the id" $id: [ID!]! = ["a"] @x, $b: Int = 1) @live {
  me: user(id: $id, filter: {a: [1, 2.5, null, true, RED, "s"], b: {}}) @include(if: true) { ...F }
  ... on User @skip(if: false) { id }
  ... { type query on: fragment }
}
{ short }
{ }
mutation { a }
subscription S { b }
fragment F on User @y { name }
"the schema" schema @z { query: Query mutation: M }
extend schema { subscription: S }
extend schema @link(url: "x")
"""doc""" type A implements & I & J @k(a: 1) { "d" type(input: Int! = 1 @d, b: [[Int!]]!): Int! @e }
interface I implements J { a: Int }
union U @d = | A | B
union V
enum E { A @deprecated(reason: "x") "b" B }
input N { a: Int = 1, b: [N!] }
scalar Date @specifiedBy(url: "x")
directive @x(a: Int = 1) @y repeatable on | FIELD | OBJECT
extend directive @x @z
extend type A @a
extend union U = C
extend input N { c: Int }
extend enum E { C }
extend scalar Date @a
extend interface I implements K
"#;
    let tree = parse(source);
    assert_eq!(errors(&tree), []);
    assert_eq!(
        outline(&tree),
        [
            "query Q{user{...F} on User{id} on ?{type query fragment}}",
            "query ?{short}",
            "query ?{}",
            "mutation ?{a}",
            "subscription S{b}",
            "fragment F on User{name}",
            "schema 2",
            "schema 1",
            "schema 0",
            "type A type",
            "interface I a",
            "union U A B",
            "union V ",
            "enum E A B",
            "input N a b",
            "scalar Date ",
            "directive x 2",
            "directive x 0",
            "type A ",
            "union U C",
            "input N c",
            "enum E C",
            "scalar Date ",
            "interface I ",
        ]
    );
    // 範囲は、書かれたものをちょうど囲む。
    let first = tree.document.definitions[0].range().of(source);
    assert!(first.starts_with("\"a query\"") && first.ends_with("fragment }\n}"));
}

/// 行の始まりにキーワードがあっても、正しい文書は文法のとおりに読む。
#[test]
fn layout_does_not_change_valid_documents() {
    let tree = parse("{\ntype\nquery { type { id } }\n}\nextend\ntype\nA { type: Int }");
    assert_eq!(errors(&tree), []);
    assert_eq!(
        outline(&tree),
        ["query ?{type query{type{id}}}", "type A type"]
    );
}

#[test]
fn unfinished_definitions_do_not_swallow_the_next() {
    let source = "type Query {
  user(id: ID!): User
  posts(first: Int = 10,
}
type User { id: ID! name }
query A { user(id: 1) {
query B { posts { id } }
\"\"\"text\"\"\"
type Post { id: ID! }
fragment F on
extend type User { x: }
";
    let tree = parse(source);
    assert_eq!(
        outline(&tree),
        [
            "type Query user posts",
            "type User id name",
            "query A{user{}}",
            "query B{posts{id}}",
            "type Post id",
            "fragment F on ?{}",
            "type User x",
        ]
    );
    let kinds: Vec<_> = errors(&tree);
    let token = |token| ErrorKind::Expected(Expected::Token(token));
    assert_eq!(
        kinds,
        [
            ("(", ErrorKind::Unclosed('(')),
            ("}", token(":")),
            ("}", token(":")),
            ("{", ErrorKind::Unclosed('{')),
            ("{", ErrorKind::Unclosed('{')),
            ("extend", ErrorKind::Expected(Expected::Name)),
            ("}", ErrorKind::Expected(Expected::Type)),
        ]
    );
}

#[test]
fn half_written_parts_are_kept() {
    for (source, expected) in [
        ("{ a: }", "query ?{?}"),
        ("{ ... }", "query ?{...?}"),
        ("{ ...on }", "query ?{on ?{}}"),
        ("{ a(b: ) c }", "query ?{a c}"),
        ("{ a(b: c: 1) d }", "query ?{a d}"),
        ("{ a(b) d }", "query ?{a d}"),
        ("{ a( d }", "query ?{a}"),
        ("{ a @ }", "query ?{a}"),
        ("{ a ? b }", "query ?{a b}"),
        ("query ($) { a }", "query ?{a}"),
        ("query ($a) { a }", "query ?{a}"),
        ("type A { a: b: Int c(d: ): [ e: Int }", "type A a b c e"),
        ("union U = A |", "union U A"),
        ("enum E { A, true }", "enum E A true"),
        ("type", "type ? "),
        ("directive @a on FIELD | NONE", "directive a 2"),
    ] {
        let tree = parse(source);
        assert_eq!(outline(&tree), [expected], "{source}");
        assert!(!tree.errors.is_empty(), "{source}");
    }
}

#[test]
fn stray_text_is_one_error() {
    let tree = parse("type A { a: Int }\n} foo bar 1\ntype B { b: Int }");
    assert_eq!(outline(&tree), ["type A a", "type B b"]);
    assert_eq!(tree.errors.len(), 1);
    assert_eq!(errors(&parse("  # comment only\n")), []);
}

#[test]
fn deep_nests_are_cut() {
    for (open, close) in [("a{", "}"), ("a(b:[", "])"), ("... @b(c:{d:", "})")] {
        let depth = 100_000;
        let source = format!("{{{}{}}}", open.repeat(depth), close.repeat(depth));
        let tree = parse(&source);
        let found = tree
            .errors
            .iter()
            .any(|error| error.kind == ErrorKind::TooDeep);
        assert!(found || open.contains("b:["), "{open}");
        drop(tree);
    }
    let lists = format!("{{a(b:{}{})}}", "[".repeat(5000), "]".repeat(5000));
    assert_eq!(parse(&lists).errors[0].kind, ErrorKind::TooDeep);
    let types = format!(
        "type A {{ a: {}Int{} }}",
        "[".repeat(5000),
        "]".repeat(5000)
    );
    assert_eq!(parse(&types).errors[0].kind, ErrorKind::TooDeep);
    let fine = format!(
        "{{{}b{}}}",
        "a{".repeat(MAX_DEPTH - 1),
        "}".repeat(MAX_DEPTH - 1)
    );
    assert_eq!(errors(&parse(&fine)), []);
}

/// どこで切れても、どの 1 文字が消えても、落ちずに終わり、範囲はソースの中に収まる。
#[test]
fn any_damage_is_survived() {
    let source = include_str!("fixtures/syntax/kitchen_sink.graphql");
    assert_eq!(errors(&parse(source)), []);
    for (at, character) in source.char_indices() {
        let cut = &source[..at];
        let without = format!("{cut}{}", &source[at + character.len_utf8()..]);
        for text in [cut, &source[at..], &without] {
            let tree = parse(text);
            for definition in &tree.document.definitions {
                let range = definition.range();
                assert!(text.get(range.start as usize..range.end as usize).is_some());
            }
        }
    }
}

/// 改行のない大きなスキーマや、読めない文字の並びでも、長さの 2 乗の時間はかからない。
#[test]
fn broken_documents_are_read_in_linear_time() {
    let start = Instant::now();
    let types: String = (0..20_000)
        .map(|at| format!("type A{at} {{ a: Int b: [Int!]! }} "))
        .collect();
    let tree = parse(&format!("{types} type {{"));
    assert_eq!(tree.document.definitions.len(), 20_001);
    assert_eq!(parse(&"\"a\" ".repeat(100_000)).errors.len(), 100_000);
    let tree = parse(&format!("{{{}", "? ".repeat(100_000)));
    assert_eq!(tree.errors.len(), 100_001);
    assert!(start.elapsed().as_secs() < 5);
}
