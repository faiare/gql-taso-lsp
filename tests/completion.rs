//! 書きかけの位置の候補。

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use gql_taso_lsp::completion::{
    Completion, ItemKind, Request, complete, description, opens_after_space,
};
use gql_taso_lsp::describe::Describer;
use gql_taso_lsp::index::{Index, summarize};
use gql_taso_lsp::resolve::{Symbol, walk};
use gql_taso_lsp::signature::signature;
use gql_taso_lsp::syntax::Tree;
use gql_taso_lsp::text::TextRange;

use client::{Client, at, place, project};
use serde_json::{Value, json};

#[allow(dead_code, reason = "一部の項目だけを使う")]
mod client;
mod support;
use support::{Disk, Files, cursor, fixture, index, parse, path};

const SCHEMA: &str = r#"
directive @log(level: Level! = LOW, to: String!) repeatable on FIELD | OBJECT
directive @once on FIELD | QUERY | FIELD_DEFINITION
type Query {
  "探す。"
  user(id: ID!, by: Filter, sort: Sort = ASC): User
  users(filters: [Filter!], ids: [ID!]!, first: Int): [User!]!
  node: Node
  any: Any
  pick(by: Pick!): User
  old: Int @deprecated
}
type Mutation { rename(id: ID!, on: Boolean!): User }
interface Node { id: ID! }
interface Named implements Node { id: ID! name(short: Boolean = false): String! }
type User implements Node & Named { id: ID! name(short: Boolean = false): String! }
type Tag { label: String }
union Any = User | Tag
input Filter { color: Color not: Filter name: String! }
input Pick @oneOf { id: ID name: String }
enum Color { RED GREEN @deprecated }
enum Sort { ASC DESC }
enum Level { LOW HIGH }
scalar Date
"#;

const FRAGMENTS: &str = "
fragment UserParts on User { id }
fragment NodeParts on Node { id }
fragment TagParts on Tag { label }
fragment Looped on User { ...UserParts ...Middle }
fragment Middle on User { ...Looped }
fragment Used on Query { user(id: $id) { id } }
query Uses($id: ID!, $n: Int) { ...Used }
";

/// `source` を `q.graphql` に書いたときの候補。
fn check<T>(source: &str, look: impl FnOnce(&Completion, &str) -> T) -> T {
    let (text, offset) = cursor(source);
    let files = [
        ("fragments.graphql", FRAGMENTS),
        ("q.graphql", &*text),
        ("schema.graphql", SCHEMA),
    ];
    let index = index(&files);
    let files = Files::new(&files);
    let path = path("q.graphql");
    let tree = parse(&text);
    let found = complete(&Request {
        schema: index.schema(&path),
        sources: &files,
        path: &path,
        tree: &tree,
        offset,
    });
    look(&found, &text)
}

fn labels(source: &str) -> String {
    check(source, |found, _| {
        let labels = found.items.iter().map(|item| &*item.label);
        labels.collect::<Vec<_>>().join(" ")
    })
}

fn all(cases: &[(&str, &str)]) {
    let mut failures = String::new();
    for (source, expected) in cases {
        let found = labels(source);
        if found != *expected {
            writeln!(failures, "{source}\n  答え: {found}\n  正解: {expected}").unwrap();
        }
    }
    assert!(failures.is_empty(), "\n{failures}");
}

/// `label` を選んだ後のソース。スニペットの印は、そのまま残す。
fn accept(source: &str, label: &str, snippets: bool) -> String {
    check(source, |found, text| {
        let item = found.items.iter().find(|item| item.label == label);
        let item = item.unwrap_or_else(|| panic!("{label} がない: {source}"));
        let snippet = item.snippet.as_ref().filter(|_| snippets);
        let (start, end) = (found.range.start as usize, found.range.end as usize);
        let inserted = snippet.unwrap_or(&item.text);
        format!("{}{inserted}{}", &text[..start], &text[end..])
    })
}

#[test]
fn selections() {
    let user = "id name ... __typename";
    let query = "user users node any pick old ... __typename __schema __type";
    all(&[
        ("{ $0 }", query),
        ("{ $0", query),
        ("query Q {\n  $0\n}\n\nquery R { old }", query),
        (
            "query Q {\n  user(id: 1) {\n    $0\n\nquery R { old }",
            user,
        ),
        ("{ us$0 }", "user users"),
        ("{ us$0er }", "user users"),
        ("{ US$0 }", "user users"),
        // 途中の文字だけが合うもの。
        ("{ er$0 }", "user users"),
        ("{ user(id: 1) { id $0 } }", user),
        ("{ user(id: 1) { id: $0 } }", "id name __typename"),
        ("{ user(id: 1) { x: n$0", "name __typename"),
        ("{ $0: old }", ""),
        ("mutation { $0 }", "rename ... __typename"),
        ("subscription { $0 }", ""),
        ("{ any { $0 } }", "... __typename"),
        ("{ any { ... on User { $0 } } }", user),
        ("{ user { ... @include(if: true) { $0 } } }", user),
        ("{ old { $0 } }", ""),
        ("{ nope { $0 } }", ""),
        ("fragment F on User { $0 }", user),
        ("fragment F on Nope { $0 }", ""),
    ]);
}

#[test]
fn spreads_and_conditions() {
    let conditions = "on Any on Named on Node on User";
    let user = format!("Looped Middle NodeParts UserParts on {conditions}");
    let own = format!("Looped Middle NodeParts on {conditions}");
    all(&[
        ("{ user { ...$0 } }", &user),
        ("{ user { ... $0", &user),
        ("{ user { ...Us$0 } }", "UserParts on User"),
        (
            "{ user { ...o$0 } }",
            &format!("on {conditions} Looped NodeParts"),
        ),
        ("{ any { ...$0 } }", &{
            let types = "on Any on Named on Node on Tag on User";
            format!("Looped Middle NodeParts TagParts UserParts on {types}")
        }),
        // 自分に戻るもの。
        ("fragment Middle on User { ...L$0 }", ""),
        ("fragment UserParts on User { ...$0 }", &{
            own.replace("Looped Middle ", "")
        }),
        ("{ user { ... on $0 } }", "Any Named Node User"),
        ("{ user { ... on $0 { id } } }", "Any Named Node User"),
        ("{ any { ... on T$0 } }", "Tag"),
        ("{ user { .$0 } }", ""),
        ("{ user { ..$0 } }", ""),
        (
            "fragment F on $0",
            "Any Mutation Named Node Query Tag User __Directive __EnumValue __Field \
             __InputValue __Schema __Type",
        ),
        ("fragment F on Us$0 { id }", "User"),
        ("fragment F $0", "on"),
        ("fragment F o$0 User { id }", "on"),
        ("fragment $0", ""),
        ("fragment F$0", ""),
    ]);
}

#[test]
fn arguments_and_values() {
    all(&[
        ("{ user($0) }", "id by sort"),
        ("{ user($0", "id by sort"),
        ("{ user(id: 1, $0) }", "by sort"),
        ("{ user($0 id: 1) }", "by sort"),
        ("{ user(s$0: ASC) }", "sort"),
        ("{ users($0) }", "ids filters first"),
        ("{ old($0) }", ""),
        ("{ user(sort: $0) }", "ASC DESC null"),
        ("{ user(sort: D$0 id: 1) }", "DESC"),
        ("{ user(id: $0) }", ""),
        ("{ user(id: 1$0) }", ""),
        ("{ user(by: {$0}) }", "name color not"),
        ("{ user(by: {name: \"a\", $0}) }", "color not"),
        ("{ user(by: {not: {c$0", "color"),
        ("{ user(by: {color: $0}) }", "RED GREEN null"),
        ("{ users(filters: [{color: R$0}]) }", "RED GREEN"),
        ("{ pick(by: {$0}) }", "id name"),
        ("{ pick(by: {id: 1, $0}) }", ""),
        ("{ old @include(if: $0) }", "true false"),
        ("mutation { rename(on: $0) }", "true false"),
        ("query ($s: Sort = $0) { old }", "ASC DESC null"),
        ("query ($s: Sort! = $0) { old }", "ASC DESC"),
        ("query ($f: [Filter] = [{$0}]) { old }", "name color not"),
    ]);
}

#[test]
fn variables_fit_the_place() {
    let query = |rest: &str| {
        let variables = "$a: ID!, $b: ID, $c: ID = 1, $d: [ID!]!, $e: Boolean, $s: Sort, $t: Sort!";
        format!("query Q({variables}) {{ {rest} }}")
    };
    for (rest, expected) in [
        ("user(id: $0)", "$a $c"),
        ("user(id: $$0)", "$a $c"),
        ("user(id: $c$0)", "$c"),
        ("user(sort: $0)", "ASC DESC $s $t null"),
        ("user(sort: $$0)", "$s $t"),
        ("user(nope: $$0)", "$a $b $c $d $e $s $t"),
        ("users(ids: $$0)", "$d"),
        ("users(ids: [$$0])", "$a $c"),
        ("pick(by: {id: $$0})", "$a $c"),
        ("old @include(if: $$0)", ""),
        ("old @log(level: $$0)", ""),
        ("user(id: $ $0)", ""),
    ] {
        assert_eq!(labels(&query(rest)), expected, "{rest}");
    }
    all(&[
        // 使う操作の変数。
        ("fragment Used on Query { user(id: $$0) { id } }", "$id"),
        (
            "fragment Used on Query { users(first: $0) { id } }",
            "$n null",
        ),
        ("fragment Unused on Query { user(id: $$0) { id } }", ""),
        ("query ($$0) { old }", ""),
        ("query ($a: ID, $b: ID = $$0) { old }", ""),
    ]);
}

#[test]
fn types_fit_the_place() {
    let input = "Boolean Color Date Filter Float ID Int Level Pick Sort String __DirectiveLocation \
                 __TypeKind";
    all(&[
        ("query ($a: $0) { old }", input),
        ("query ($a: [$0]) { old }", input),
        ("query ($a: Fi$0", "Filter"),
        ("type A { a: Filt$0 }", ""),
        ("type A { a: Us$0\n  b: Int }", "User"),
        ("type A { a: [Us$0", "User"),
        ("type A { a(b: Us$0): Int }", ""),
        ("type A { a(b: $0): Int }", input),
        ("input A { a: $0 }", &format!("A {input}")),
        ("directive @a(b: $0) on FIELD", input),
        ("type A implements $0", "Named Node"),
        ("type A implements Node & $0", "Named"),
        ("type A implements $0 & Node { id: ID! }", "Named"),
        ("interface A implements N$0 { id: ID! }", "Named Node"),
        (
            "union A = $0",
            "Mutation Query Tag User __Directive __EnumValue __Field __InputValue __Schema __Type",
        ),
        (
            "union A = User | T$0",
            "Tag Mutation __Directive __InputValue __Type",
        ),
        ("schema { query: Q$0 }", "Query"),
        (
            "extend type $0",
            "Mutation Query Tag User __Directive __EnumValue __Field __InputValue __Schema __Type",
        ),
        ("extend input $0", "Filter Pick"),
        ("type $0", ""),
        ("type Us$0 { a: Int }", ""),
    ]);
}

#[test]
fn directives_fit_the_place() {
    all(&[
        ("{ old @$0 }", "@include @log @once @skip"),
        ("{ old @once @$0 }", "@include @log @skip"),
        ("{ old @$0 @once @log }", "@include @log @skip"),
        ("{ old @in$0(if: true) }", "@include"),
        ("query @$0 { old }", "@once"),
        ("{ ... @$0 { old } }", "@include @skip"),
        ("type A @$0 { a: Int }", "@log"),
        ("type A { a: Int @$0 }", "@deprecated @once"),
        ("enum A { B @$0 }", "@deprecated"),
        ("input A @$0 { a: Int }", "@oneOf"),
        ("scalar A @$0", "@specifiedBy"),
        (
            "extend directive @$0",
            "@deprecated @include @log @once @oneOf @skip @specifiedBy",
        ),
        ("{ old @log($0) }", "to level"),
        ("{ old @log(level: $0) }", "LOW HIGH"),
        ("scalar A @specifiedBy($0)", "url"),
        ("{ old @ $0 }", ""),
    ]);
}

#[test]
fn keywords_fit_the_place() {
    let executable = "query mutation subscription fragment";
    let types = "type input enum interface union scalar extend schema directive";
    let queries = format!("{executable} {types}");
    let schemas = format!("{types} {executable}");
    all(&[
        ("$0", &queries),
        ("{ old }\n$0", &queries),
        ("{ old } $0", &queries),
        ("{ old }\nfr$0\nquery R { old }", "fragment"),
        ("scalar A\n$0", &schemas),
        ("scalar A $0", ""),
        ("type A { a: Int }\n\n$0\n\ntype B { b: Int }", &schemas),
        ("\"説明。\"\nex$0", ""),
        ("\"説明。\"\nty$0", "type"),
        (
            "extend $0",
            "scalar type interface union enum input schema directive",
        ),
        ("extend sc$0", "scalar schema"),
        ("type A $0", "implements"),
        ("type A im$0 { a: Int }", "implements"),
        ("input A $0", ""),
        ("schema { $0 }", "query mutation subscription"),
        ("schema { query: Query $0 }", "mutation subscription"),
        ("directive @a $0", "repeatable on"),
        ("directive @a(b: Int) $0", "repeatable on"),
        ("directive @a repeatable $0", "on"),
        (
            "directive @a on S$0",
            "SUBSCRIPTION SCHEMA SCALAR FRAGMENT_SPREAD",
        ),
        (
            "directive @a on FIELD | FIELD$0",
            "FIELD_DEFINITION INPUT_FIELD_DEFINITION",
        ),
        ("query Q $0", ""),
        ("query Q\n$0", ""),
        ("query Q($0", ""),
        ("enum A { $0 }", ""),
        ("input A { $0 }", ""),
    ]);
}

#[test]
fn nothing_is_offered_in_comments_and_strings() {
    for source in [
        "{ # $0\n old }",
        "{ old #$0",
        "{ user(id: \"$0\") { id } }",
        "{ user(id: \"a $0",
        "{ user(id: \"\"\"a\n$0 b\"\"\") { id } }",
        "\"\"\"\n$0\n\"\"\"\ntype A { a: Int }",
        "\"a $0\" type A { a: Int }",
        "{ users(first: 1.$0) }",
        "{ users(first: -$0) }",
    ] {
        assert_eq!(labels(source), "", "{source}");
    }
    assert_eq!(labels("{ # a\n us$0 }"), "user users");
    assert_eq!(labels("{ user(id: \"#\") { i$0 } }"), "id");
}

#[test]
fn fields_of_interfaces_are_offered_until_they_are_written() {
    all(&[
        ("type A implements Named { $0 }", "id name"),
        ("type A implements Named { id: ID! $0 }", "name"),
        ("type A implements Named {\n  id: ID!\n  name$0\n}", "name"),
        (
            "type A implements Node { i$0 }\nextend type A implements Named",
            "id",
        ),
        (
            "type A { a: Int }\nextend type A implements Node { $0 }",
            "id",
        ),
        (
            "type A { id: ID! }\nextend type A implements Node { $0 }",
            "",
        ),
        ("type A { $0 }", ""),
    ]);
    let source = "type A implements Named { na$0 }";
    let expected = "type A implements Named { name(short: Boolean = false): String! }";
    assert_eq!(accept(source, "name", false), expected);
    let source = "type A implements Named { na$0: String }";
    let expected = "type A implements Named { name: String }";
    assert_eq!(accept(source, "name", false), expected);
}

#[test]
fn accepted_items_replace_the_word() {
    for (source, label, expected) in [
        ("{ us$0er }", "user", "{ user(id: $1) { $0 } }"),
        ("{ $0old }", "user", "{ user(id: $1) { $0 }old }"),
        ("{ us$0 { id } }", "user", "{ user(id: $1) { id } }"),
        ("{ us$0(id: 1) { id } }", "user", "{ user(id: 1) { id } }"),
        ("{ $0 }", "node", "{ node { $0 } }"),
        ("{ $0 }", "old", "{ old }"),
        ("{ user($0) }", "sort", "{ user(sort: $0) }"),
        ("{ user(so$0: ASC) }", "sort", "{ user(sort: ASC) }"),
        ("{ old @l$0 }", "@log", "{ old @log(to: $1) }"),
        ("{ old @l$0(to: 1) }", "@log", "{ old @log(to: 1) }"),
        ("{ old @s$0 }", "@skip", "{ old @skip(if: $1) }"),
        (
            "{ any { ...$0 } }",
            "on Tag",
            "{ any { ... on Tag { $0 } } }",
        ),
        (
            "{ any { ... $0 } }",
            "on Tag",
            "{ any { ... on Tag { $0 } } }",
        ),
        ("{ any { ...$0 } }", "TagParts", "{ any { ...TagParts } }"),
        (
            "{ any { ... on T$0 { id } } }",
            "Tag",
            "{ any { ... on Tag { id } } }",
        ),
        ("fragment F on T$0", "Tag", "fragment F on Tag { $0 }"),
    ] {
        assert_eq!(accept(source, label, true), expected, "{source}");
    }
    for (source, label, expected) in [
        ("{ us$0 }", "user", "{ user }"),
        ("{ user($0) }", "sort", "{ user(sort) }"),
        ("{ old @s$0 }", "@skip", "{ old @skip }"),
        ("{ any { ...$0 } }", "on Tag", "{ any { ... on Tag } }"),
        (
            "query ($s: Sort) { user(sort: $$0) }",
            "$s",
            "query ($s: Sort) { user(sort: $s) }",
        ),
        (
            "query ($s: Sort) { user(sort: $0) }",
            "$s",
            "query ($s: Sort) { user(sort: $s) }",
        ),
    ] {
        assert_eq!(accept(source, label, false), expected, "{source}");
    }
}

#[test]
fn items_are_described() {
    check("{ $0 }", |found, _| {
        let named = |name| found.items.iter().find(|item| item.label == name).unwrap();
        assert_eq!(named("users").detail.as_deref(), Some("[User!]!"));
        assert_eq!(named("users").kind, ItemKind::Field);
        assert!(named("old").is_deprecated && !named("user").is_deprecated);
    });
    let files = [("schema.graphql", SCHEMA)];
    let index = index(&files);
    let files = Files::new(&files);
    let schema = index.schema(&path("schema.graphql"));
    let describer = Describer::new(&files);
    let of = |name| {
        let owner = Some("Query");
        let symbol = Symbol::Field { owner, name };
        description(schema, &describer, symbol)
    };
    assert_eq!(of("user").as_deref(), Some("探す。"));
    assert_eq!(of("old"), None);
    assert_eq!(
        of("__typename").as_deref(),
        Some("The name of the object type.")
    );
}

#[test]
fn many_items_are_cut() {
    let types: String = (0..1000).fold(String::new(), |mut all, number| {
        write!(all, "scalar T{number} ").unwrap();
        all
    });
    let source = format!("{types}type A {{ a: T99$0 }}");
    check(&source, |found, _| {
        assert!(!found.is_incomplete);
        assert_eq!(found.items[0].label, "T99");
    });
    check(&source.replace("T99$0", "$0"), |found, _| {
        assert!(found.is_incomplete && found.items.len() < 1000);
    });
}

#[test]
fn a_space_opens_the_list_only_where_something_must_follow() {
    for source in [
        "{ ",
        "a(b: ",
        "a(b: 1, ",
        "... ",
        "fragment F on ",
        "extend ",
        "A | ",
        "= ",
    ] {
        assert!(opens_after_space(source), "{source}");
    }
    for source in ["", "{ a ", "query ", "a(b: 1) ", "} ", "notion "] {
        assert!(!opens_after_space(source), "{source}");
    }
}

/// ディスクのファイルを、`text` に書き換えたときの候補。
fn complete_at(index: &Index, path: &Path, text: &str, offset: u32) -> Vec<String> {
    let tree = parse(text);
    let mut index = index.clone();
    index.set(path, summarize(&tree));
    let found = complete(&Request {
        schema: index.schema(path),
        sources: &Disk,
        path,
        tree: &tree,
        offset,
    });
    let range = found.range;
    assert!(range.touches(offset), "{range:?} {offset}");
    assert!(!range.of(text).contains('\n'));
    found.items.into_iter().map(|item| item.label).collect()
}

/// 名前の種類と、その範囲。
fn names(tree: &Tree, index: &Index, path: &Path) -> Vec<(&'static str, bool, TextRange)> {
    let mut found = Vec::new();
    walk(tree, index.schema(path), |occurrence| {
        let kind = match occurrence.symbol {
            Symbol::Type(_) => "型",
            Symbol::Field { .. } => "フィールド",
            Symbol::Argument { .. } => "引数",
            Symbol::InputField { .. } => "input のフィールド",
            Symbol::EnumValue { .. } => "enum の値",
            Symbol::Directive(_) => "ディレクティブ",
            Symbol::Fragment(_) => "フラグメント",
            Symbol::Operation(_) => "操作",
            Symbol::Variable { .. } => "変数",
            Symbol::Alias(_) => "別名",
        };
        found.push((kind, occurrence.is_definition, occurrence.range));
    });
    found
}

/// フィクスチャのどの名前も、途中まで打てば候補に出る。
///
/// 出ないものは、理由と合わせて `tests/completion_unanswered.txt` に並べる。
#[test]
fn every_written_name_is_offered() {
    let index = fixture("blog");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/blog");
    let mut unanswered = String::new();
    let mut total = 0;
    for (path, _) in index.files() {
        let source = fs::read_to_string(path).unwrap();
        let tree = parse(&source);
        for (kind, is_definition, range) in names(&tree, &index, path) {
            let name = range.of(&source);
            let typed = range.start as usize + name.len().div_ceil(2);
            let before = &source[..typed];
            let offset = u32::try_from(typed).unwrap();
            let is_offered = |text: &str| {
                let labels = complete_at(&index, path, text, offset);
                labels
                    .iter()
                    .any(|l| l.trim_start_matches(['$', '@']) == name)
            };
            total += 1;
            let line = before.matches('\n').count() + 1;
            let file = path.strip_prefix(&root).unwrap().display();
            let place = format!("{file}:{line} {kind} {name}");
            // 後ろを残したまま、名前だけが途中のとき。
            let rest = [before, &source[range.end as usize..]].concat();
            let [cut, kept] = [is_offered(before), is_offered(&rest)];
            if !cut || !kept {
                let reason = if is_definition {
                    "新しく付ける名前"
                } else if kept {
                    "後ろの宣言を消した"
                } else {
                    "?"
                };
                writeln!(unanswered, "{place}: {reason}").unwrap();
            }
        }
    }
    assert!(total > 200, "{total}");
    let list = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/completion_unanswered.txt");
    if std::env::var_os("UPDATE_UNANSWERED").is_some() {
        fs::write(&list, &unanswered).unwrap();
    }
    assert_eq!(unanswered, fs::read_to_string(&list).unwrap());
    assert!(!unanswered.contains('?'), "{unanswered}");
}

/// どこで切れても、どこにカーソルがあっても落ちない。
#[test]
fn no_position_breaks_the_completion() {
    for name in ["blog", "syntax"] {
        let index = fixture(name);
        for (path, _) in index.files() {
            let source = fs::read_to_string(path).unwrap();
            for (at, _) in source.char_indices() {
                let offset = u32::try_from(at).unwrap();
                complete_at(&index, path, &source[..at], offset);
                complete_at(&index, path, &source, offset);
                let sources = &Disk;
                let schema = index.schema(path);
                for text in [&source[..at], &source] {
                    let tree = &parse(text);
                    let request = Request {
                        schema,
                        sources,
                        path,
                        tree,
                        offset,
                    };
                    let _ = signature(&request);
                }
            }
        }
    }
}

const DEPRECATED: &str = "\
type Query {
  \"探す。\"
  user(id: ID!): User @deprecated
}
type User { id: ID! sort(by: Sort): Int }
enum Sort { \"昇順。\" ASC }
";

/// `q.graphql` が `text` のときの、`needle` の後ろでの答え。
fn ask(client: &mut Client, path: &Path, text: &str, needle: &str, typed: Option<&str>) -> Value {
    client.did_open(path, text);
    let (line, column) = place(text, needle);
    let mut params = at(path, line, column + needle.encode_utf16().count());
    params["context"] = match typed {
        Some(typed) => json!({"triggerKind": 2, "triggerCharacter": typed}),
        None => json!({"triggerKind": 1}),
    };
    let answer = client.request("textDocument/completion", &params);
    client.did_close(path);
    answer
}

fn item<'a>(answer: &'a Value, label: &str) -> &'a Value {
    let mut items = answer["items"].as_array().unwrap().iter();
    items.find(|item| item["label"] == label).unwrap()
}

/// 相手の宣言したものだけを使う。
#[test]
fn items_follow_the_capabilities() {
    let root = project("completion", &[("schema.graphql", DEPRECATED)]);
    let path = root.join("q.graphql");
    let text = "# あ😀\n{ us }";

    let mut client = Client::open(&root, &json!({}));
    let answer = ask(&mut client, &path, text, "{ us", None);
    let user = item(&answer, "user");
    assert_eq!(user["detail"], "User");
    assert_eq!(user["sortText"], "0000");
    let range = json!({"start": {"line": 1, "character": 2}, "end": {"line": 1, "character": 4}});
    assert_eq!(user["textEdit"], json!({"range": range, "newText": "user"}));
    for name in ["tags", "deprecated", "insertTextFormat", "documentation"] {
        assert!(user.get(name).is_none(), "{name}");
    }
    // 何も宣言していない相手には、説明を後から足す。
    let resolved = client.request("completionItem/resolve", user);
    assert_eq!(
        resolved["documentation"],
        json!({"kind": "plaintext", "value": "探す。"})
    );

    let declared = json!({"textDocument": {"completion": {"completionItem": {
        "snippetSupport": true,
        "tagSupport": {"valueSet": [1]},
        "deprecatedSupport": true,
        "documentationFormat": ["markdown", "plaintext"],
        "resolveSupport": {"properties": ["detail"]},
    }, "completionItemKind": {"valueSet": [20]}}}});
    let mut client = Client::open(&root, &declared);
    let answer = ask(&mut client, &path, text, "{ us", None);
    let user = item(&answer, "user");
    assert_eq!(user["textEdit"]["newText"], "user(id: $1) { $0 }");
    assert_eq!(user["insertTextFormat"], 2);
    assert_eq!(user["tags"], json!([1]));
    assert!(user.get("deprecated").is_none());
    // 説明を後から受け取れないので、初めから付ける。
    let text_of = json!({"kind": "markdown", "value": "探す。"});
    assert_eq!(user["documentation"], text_of);
    assert_eq!(client.request("completionItem/resolve", user), *user);
    let values = ask(
        &mut client,
        &path,
        "{ user(id: 1) { sort(by: ) } }",
        "by: ",
        None,
    );
    assert_eq!(item(&values, "ASC")["kind"], 20);

    let declared = json!({"textDocument": {"completion": {"completionItem": {
        "deprecatedSupport": true,
    }}}});
    let mut client = Client::open(&root, &declared);
    let answer = ask(&mut client, &path, text, "{ us", None);
    assert_eq!(item(&answer, "user")["deprecated"], true);
    let values = ask(
        &mut client,
        &path,
        "{ user(id: 1) { sort(by: ) } }",
        "by: ",
        None,
    );
    let value = item(&values, "ASC");
    // `Reference` までしか知らない相手。
    assert_eq!(value["kind"], 12);
    let resolved = client.request("completionItem/resolve", value);
    assert_eq!(resolved["documentation"]["value"], "昇順。");
}

#[test]
fn a_typed_space_opens_nothing_after_a_name() {
    let root = project("completion_space", &[("schema.graphql", SCHEMA)]);
    let path = root.join("q.graphql");
    let mut client = Client::open(&root, &json!({}));
    let space = Some(" ");
    assert!(ask(&mut client, &path, "{ old  }", "old ", space).is_null());
    assert!(!ask(&mut client, &path, "{ old  }", "old ", None).is_null());
    assert!(!ask(&mut client, &path, "{ user(sort: ) }", "sort: ", space).is_null());
    // 扱わない文書。
    let other = root.join("a.txt");
    let answer = client.request("textDocument/completion", &at(&other, 0, 0));
    assert!(answer.is_null());
}

/// 印の付いていない候補と、壊れた印の候補は、そのまま返す。
#[test]
fn unknown_items_are_returned_as_they_are() {
    let root = project("completion_unknown", &[("schema.graphql", SCHEMA)]);
    let mut client = Client::open(&root, &json!({}));
    let file = client::uri(&root.join("schema.graphql"));
    for data in [
        Value::Null,
        json!([]),
        json!([file, ["field", "user"]]),
        json!([file, ["none", "user"]]),
        json!([file, ["argument", "id", "Query"]]),
        json!(["a b", ["type", "User"]]),
    ] {
        let item = json!({"label": "a", "data": data});
        assert_eq!(client.request("completionItem/resolve", &item), item);
    }
}
