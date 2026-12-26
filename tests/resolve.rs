//! 書かれた名前の指すもの。

use gql_taso_lsp::resolve::{ArgumentOwner, Symbol, at, walk};

mod support;
use support::{cursor, index, parse, path};

const SCHEMA: &str = "
type Query { user(id: ID!, by: Filter): User node: Node }
interface Node { id: ID! }
type User implements Node { id: ID! friends(first: Int): [User!]! }
input Filter { color: Color not: [Filter!] }
enum Color { RED }
directive @log(level: Color) on FIELD
";

fn shown(symbol: Symbol) -> String {
    let owner = |owner: Option<&str>| owner.unwrap_or("?").to_owned();
    match symbol {
        Symbol::Type(name) => format!("type {name}"),
        Symbol::Field { owner: o, name } => format!("field {}.{name}", owner(o)),
        Symbol::Argument { owner: o, name } => match o {
            ArgumentOwner::Field { owner: o, field } => {
                format!("argument {}.{field}({name})", owner(o))
            }
            ArgumentOwner::Directive(directive) => format!("argument @{directive}({name})"),
        },
        Symbol::InputField { owner: o, name } => format!("input {}.{name}", owner(o)),
        Symbol::EnumValue { owner: o, name } => format!("value {}.{name}", owner(o)),
        Symbol::Directive(name) => format!("directive {name}"),
        Symbol::Fragment(name) => format!("fragment {name}"),
        Symbol::Operation(name) => format!("operation {name}"),
        Symbol::Variable { definition, name } => format!("variable {definition}${name}"),
        Symbol::Alias(name) => format!("alias {name}"),
    }
}

fn all(source: &str) -> Vec<String> {
    let index = index(&[("schema.graphql", SCHEMA)]);
    let tree = parse(source);
    let mut found = Vec::new();
    let mut last = 0;
    walk(&tree, index.schema(&path("q.graphql")), |occurrence| {
        assert_eq!(occurrence.range.of(&tree.source), occurrence.symbol.name());
        assert!(occurrence.range.start >= last);
        last = occurrence.range.start;
        let mark = if occurrence.is_definition { "+" } else { "" };
        found.push(format!("{mark}{}", shown(occurrence.symbol)));
    });
    found
}

#[test]
fn names_in_operations_are_typed() {
    let source = "query Q($c: Color = RED) {
  me: user(id: 1, by: {not: [{color: $c}]}) @log(level: RED) {
    friends(first: 1) { id ...F }
    ... on Node { id }
    ... { nope { x } }
  }
}
fragment F on User { __typename }";
    let fragment = source.find("fragment").unwrap();
    assert!(fragment > 0);
    assert_eq!(
        all(source),
        [
            "+operation Q",
            "+variable 0$c",
            "type Color",
            "value Color.RED",
            "+alias me",
            "field Query.user",
            "argument Query.user(id)",
            "argument Query.user(by)",
            "input Filter.not",
            "input Filter.color",
            "variable 0$c",
            "directive log",
            "argument @log(level)",
            "value Color.RED",
            "field User.friends",
            "argument User.friends(first)",
            "field User.id",
            "fragment F",
            "type Node",
            "field Node.id",
            "field User.nope",
            "field ?.x",
            "+fragment F",
            "type User",
            "field User.__typename",
        ]
    );
}

#[test]
fn names_in_schemas_are_typed() {
    assert_eq!(
        all(
            "extend type User implements Node @log(level: RED) { a(b: Color = RED): [User] }
union U = User
enum E { X }
input I { f: Filter = {color: RED} }
schema { query: Query }
directive @d(a: Int) on FIELD"
        ),
        [
            "type User",
            "type Node",
            "directive log",
            "argument @log(level)",
            "value Color.RED",
            "+field User.a",
            "+argument User.a(b)",
            "type Color",
            "value Color.RED",
            "type User",
            "+type U",
            "type User",
            "+type E",
            "+value E.X",
            "+type I",
            "+input I.f",
            "type Filter",
            "input Filter.color",
            "value Color.RED",
            "type Query",
            "+directive d",
            "+argument @d(a)",
            "type Int",
        ]
    );
}

#[test]
fn the_name_at_the_cursor_is_found() {
    let index = index(&[("schema.graphql", SCHEMA)]);
    let schema = index.schema(&path("q.graphql"));
    for (source, expected) in [
        ("{ us$0er { id } }", Some("field Query.user")),
        ("{ $0user { id } }", Some("field Query.user")),
        ("{ user$0 { id } }", Some("field Query.user")),
        ("{ user {$0 id } }", None),
        ("{ user @log$0(level: RED) { id } }", Some("directive log")),
        ("query ($a:Int$0){ user }", Some("type Int")),
    ] {
        let (text, offset) = cursor(source);
        let tree = parse(&text);
        let found = at(&tree, schema, offset).map(|found| shown(found.symbol));
        assert_eq!(found.as_deref(), expected, "{source}");
    }
}
