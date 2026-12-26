//! 誤りの見つけ方のうち、複数のファイルにまたがるものと、誤りと言わないもの。
//!
//! 1 つずつの規則は、`tests/validation/` が公式の実装の例で確かめる。

use std::fmt::Write as _;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use gql_taso_lsp::diagnostics::{Diagnostic, Severity, Tag, Target, diagnose};
use gql_taso_lsp::folders::Folders;
use gql_taso_lsp::index::{Index, is_introspection};
use gql_taso_lsp::locale::Locale;
use gql_taso_lsp::project::{load, read_tree};
use gql_taso_lsp::sources::Sources;
use support::{Files, marked};

mod support;

fn diagnose_file(
    index: &Index,
    sources: &dyn Sources,
    path: &Path,
    locale: Locale,
) -> Vec<Diagnostic> {
    let tree = sources.tree(path).unwrap();
    let target = Target {
        path,
        tree: &tree,
        index,
        sources,
    };
    diagnose(target, locale, &AtomicBool::new(false))
}

/// 印を除いたファイルと、それぞれの誤り。
fn found(files: &[(&str, &str)], locale: Locale) -> Vec<Vec<Diagnostic>> {
    let texts: Vec<_> = files
        .iter()
        .map(|(name, text)| (*name, marked(text).text))
        .collect();
    let texts: Vec<_> = texts.iter().map(|(name, text)| (*name, &**text)).collect();
    let index = support::index(&texts);
    let sources = Files::new(&texts);
    let paths = files.iter().map(|(name, _)| support::path(name));
    paths
        .map(|path| diagnose_file(&index, &sources, &path, locale))
        .collect()
}

/// `«…»` の範囲に、順に `expected` の誤りがあり、ほかにはないこと。
fn check(files: &[(&str, &str)], expected: &[&str]) {
    let found = found(files, Locale::English);
    let mut codes = Vec::new();
    for ((name, text), found) in files.iter().zip(&found) {
        let ranges: Vec<_> = found.iter().map(|one| one.range).collect();
        assert_eq!(ranges, marked(text).ranges, "{name}: {text}\n{found:#?}");
        codes.extend(found.iter().map(|one| one.code));
    }
    assert_eq!(codes, expected, "{files:?}");
}

const SCHEMA: &str = "type Query { user(id: ID!): User users(first: Int, role: Role): [User!]! node: Node }
interface Node { id: ID! }
type User implements Node { id: ID! name: String role: Role friend: User old: Int @deprecated(reason: \"Use name\") }
enum Role { ADMIN MEMBER }
";

/// [`SCHEMA`] と一緒に調べる。
fn check_query(files: &[(&str, &str)], expected: &[&str]) {
    let mut all = files.to_vec();
    all.push(("schema.graphql", SCHEMA));
    check(&all, expected);
}

#[test]
fn the_fixtures_have_no_errors() {
    for name in [
        "blog",
        "introspection",
        "lighthouse",
        "monorepo",
        "typescript",
    ] {
        let index = support::fixture(name);
        let mut count = 0;
        for (path, _) in index.files() {
            if is_introspection(path) {
                continue;
            }
            let mut found = diagnose_file(&index, &support::Disk, path, Locale::English);
            // `typescript` には、どこでも広げていないフラグメントが 1 つある。
            found.retain(|one| one.code != "unused-fragment");
            assert_eq!(found, [], "{}", path.display());
            assert!(read_tree(path).is_some());
            count += 1;
        }
        assert!(count > 0);
    }
}

#[test]
fn unknown_names_need_a_complete_schema() {
    let query = "{ user(id: 1) { nam } }";
    check_query(
        &[("a.graphql", "{ user(id: 1) { «nam» } }")],
        &["unknown-field"],
    );
    // スキーマがない。
    check(&[("a.graphql", query)], &[]);
    // スキーマに書きかけの所がある。
    check(
        &[
            ("a.graphql", query),
            ("schema.graphql", SCHEMA),
            ("b.graphql", "type A { a: «}»"),
        ],
        &["syntax"],
    );
    // 宣言のないディレクティブは、フィールドを足すかもしれない。
    check(
        &[
            ("a.graphql", query),
            ("schema.graphql", SCHEMA),
            ("b.graphql", "type A @model { a: Int }"),
        ],
        &[],
    );
    // 型 Query のない、スキーマの一部だけのプロジェクト。
    check(&[("a.graphql", "extend type Post { author: User }")], &[]);
}

#[test]
fn declarations_in_several_files_overlap() {
    check(
        &[
            (
                "a.graphql",
                "query A { user { id name age «email» } } query B($a: Int) { user(id: $a) { id } }",
            ),
            (
                "one.graphql",
                "type Query { user(id: ID): User } type User { id: ID name: String }",
            ),
            (
                "two.graphql",
                "type Query { user(id: Int): User } type User { id: ID age: Int }",
            ),
            ("three.graphql", "scalar ID scalar String scalar DateTime"),
            ("four.graphql", "scalar DateTime"),
        ],
        &["unknown-field"],
    );
}

#[test]
fn duplicates_are_reported_within_a_file() {
    check(
        &[(
            "a.graphql",
            "type A { a: Int «a»: Int } type «A» { b: Int } extend type A { «a»: Int }",
        )],
        &["duplicate-field", "duplicate-type", "duplicate-field"],
    );
    check_query(
        &[
            ("a.graphql", "query A { node { id } }"),
            ("b.graphql", "query A { node { id } }"),
            ("c.graphql", "{ node { id } }"),
        ],
        &[],
    );
}

#[test]
fn names_of_frameworks_are_known() {
    check(
        &[
            (
                "schema.graphql",
                "type Query { at: AWSDateTime any: _Any posts: [Post!]! @paginate all: [Post!]! @hasMany(type: PAGINATOR) one: [Post!]! @hasMany }
type Post { id: ID! }
input A { fields: FieldSet a: _ }
directive @paginate on FIELD_DEFINITION
directive @hasMany(type: Kind) on FIELD_DEFINITION
enum Kind { PAGINATOR }
",
            ),
            (
                "a.graphql",
                "query A { at posts { data { id } paginatorInfo { total } } all(first: 1) { data { id } } one { «data» { id } } }
query B { _entities(representations: []) { id } local @client { a } at @connection(key: \"a\") }",
            ),
        ],
        &["unknown-field"],
    );
}

#[test]
fn fragments_of_other_files_are_followed() {
    // 変数は、広げた先でも使える。
    check_query(
        &[
            (
                "a.graphql",
                "query A($first: Int, «$unused»: Int) { ...Users }",
            ),
            (
                "b.graphql",
                "fragment Users on Query { users(first: $first) { id } }",
            ),
        ],
        &["unused-variable"],
    );
    // 足りない変数は、操作の側では広げた所に、フラグメントの側では使った所に出す。
    check_query(
        &[
            ("a.graphql", "query A { ...«Users» }"),
            (
                "b.graphql",
                "fragment Users on Query { users(first: «$first») { id } }",
            ),
        ],
        &["undefined-variable", "undefined-variable"],
    );
    // 正しい操作が 1 つでもあれば、フラグメントの側の誤りではない。
    check_query(
        &[
            ("a.graphql", "query A { ...«Users» }"),
            (
                "b.graphql",
                "fragment Users on Query { users(first: $first) { id } }",
            ),
            ("c.graphql", "query C($first: Int) { ...Users }"),
        ],
        &["undefined-variable"],
    );
    // 間に別のファイルのフラグメントがあっても届く。
    check_query(
        &[
            ("a.graphql", "query A($first: String) { ...«Outer» }"),
            ("b.graphql", "fragment Outer on Query { ...Users }"),
            (
                "c.graphql",
                "fragment Users on Query { users(first: «$first») { id } }",
            ),
        ],
        &["mismatched-variable", "mismatched-variable"],
    );
    // 同じ名前のものが 2 つあれば、どちらか分からない。
    check_query(
        &[
            ("a.graphql", "query A($first: Int) { ...Users }"),
            (
                "b.graphql",
                "fragment Users on Query { users(first: $other) { id } }",
            ),
            ("c.graphql", "fragment Users on Query { users { id } }"),
        ],
        &[],
    );
    // ほかのファイルの中との食い違い。
    check_query(
        &[
            ("a.graphql", "{ «users»(first: 1) { id } ...Users }"),
            (
                "b.graphql",
                "fragment Users on Query { users(first: 2) { id } }",
            ),
        ],
        &["conflicting-fields"],
    );
    // ほかのファイルを通る輪。
    check_query(
        &[
            ("a.graphql", "fragment A on User { friend { ...«B» } }"),
            ("b.graphql", "fragment B on User { friend { ...«A» } }"),
        ],
        &["fragment-cycle", "fragment-cycle"],
    );
}

#[test]
fn unused_fragments_are_hints() {
    let files = [
        ("a.graphql", "fragment «A» on User { id }"),
        ("b.graphql", "{ node { ...B } }"),
        ("c.graphql", "fragment B on User { id }"),
    ];
    check_query(&files, &["unused-fragment"]);
    let hint = &found(&files, Locale::Japanese)[0][0];
    assert_eq!(hint.severity, Severity::Hint);
    assert_eq!(hint.tag, Some(Tag::Unnecessary));
    assert_eq!(hint.message, "フラグメント `A` は使われていない");
}

#[test]
fn deprecated_names_are_hints() {
    let files = [
        ("a.graphql", "{ user(id: 1) { «old» } }"),
        ("schema.graphql", SCHEMA),
    ];
    check(&files, &["deprecated"]);
    let hint = &found(&files, Locale::Japanese)[0][0];
    assert_eq!(
        (hint.severity, hint.tag),
        (Severity::Hint, Some(Tag::Deprecated))
    );
    assert!(hint.message.contains("Use name"), "{}", hint.message);
}

#[test]
fn messages_suggest_similar_names() {
    let files = [
        ("a.graphql", "{ usr(id: 1) { id } }"),
        ("schema.graphql", SCHEMA),
    ];
    let english = &found(&files, Locale::English)[0][0].message;
    let japanese = &found(&files, Locale::Japanese)[0][0].message;
    assert!(english.contains("`user`"), "{english}");
    assert!(japanese.contains("もしかして"), "{japanese}");
}

#[test]
fn duplicates_lead_to_the_first_one() {
    let files = [("a.graphql", "type A { a: Int }\ntype A { a: Int }")];
    let duplicate = &found(&files, Locale::English)[0][0];
    let related = &duplicate.related[0];
    assert_eq!(related.place.range.start, 5);
    assert_eq!(&*related.place.path, support::path("a.graphql"));
}

#[test]
fn broken_definitions_are_not_checked() {
    check_query(
        &[(
            "a.graphql",
            "query A($id: ID!) { user(id: «)» { nam } }\nquery B { «usr» { id } }",
        )],
        &["syntax", "unknown-field"],
    );
}

/// 悪意のある入力でも、短い時間で終わる。
#[test]
fn hostile_documents_finish_quickly() {
    // 互いに広げ合う、多くのフラグメント。
    let mut mutual = String::from("query A { ...F0 }\n");
    for n in 0..300 {
        write!(mutual, "fragment F{n} on User {{ friend {{ ").unwrap();
        for other in 0..300 {
            write!(mutual, "...F{other} ").unwrap();
        }
        mutual.push_str("} id }\n");
    }
    // 長い連鎖。
    let mut chain = String::from("query A { user(id: $id) { ...F0 } }\n");
    for n in 0..20_000 {
        writeln!(chain, "fragment F{n} on User {{ ...F{} id }}", n + 1).unwrap();
    }
    chain.push_str("fragment F20000 on User { id }");
    // 同じ名前の、多くのフィールド。
    let same = format!("{{ {} }}", "users { friend { id name } } ".repeat(10_000));
    // 段ごとに倍に増える、入れ子のフラグメント。
    let mut doubling = String::from("query A { node { ...F0 } }\n");
    for n in 0..60 {
        let next = n + 1;
        writeln!(
            doubling,
            "fragment F{n} on User {{ a: friend {{ ...F{next} }} a: friend {{ ...F{next} }} b: friend {{ ...F{next} }} }}"
        )
        .unwrap();
    }
    doubling.push_str("fragment F60 on User { id }");
    // 同じ深さまで続く、多くの操作。
    let mut operations = String::new();
    for n in 0..400 {
        writeln!(
            operations,
            "query Q{n}($a: Int) {{ user(id: 1) {{ ...F0 }} }}"
        )
        .unwrap();
    }
    for n in 0..400 {
        writeln!(operations, "fragment F{n} on User {{ ...F{} }}", n + 1).unwrap();
    }
    operations.push_str("fragment F400 on User { id }");
    // 多くの型の、輪になった input。
    let mut inputs = String::from("type Query { a(b: I0): Int }\n");
    for n in 0..5_000 {
        writeln!(inputs, "input I{n} {{ next: I{}! }}", (n + 1) % 5_000).unwrap();
    }
    let documents = [
        ("mutual", mutual),
        ("chain", chain),
        ("same", same),
        ("doubling", doubling),
        ("operations", operations),
        ("inputs", inputs),
    ];
    for (name, text) in &documents {
        let files = [("a.graphql", &**text), ("schema.graphql", SCHEMA)];
        let index = support::index(&files);
        let sources = Files::new(&files);
        let path = support::path("a.graphql");
        let start = Instant::now();
        diagnose_file(&index, &sources, &path, Locale::English);
        // 最適化のないビルドは、およそ 10 倍遅い。
        let limit = if cfg!(debug_assertions) { 10 } else { 1 };
        let taken = start.elapsed();
        println!("{name}: {taken:?}");
        assert!(taken < Duration::from_secs(limit), "{name}: {taken:?}");
    }
}

/// TypeScript などでは、1 つの文書ごとに調べる。
#[test]
fn embedded_documents_are_checked_one_by_one() {
    check_query(
        &[(
            "a.ts",
            "const a = gql`query A { node { id } }`;
const b = gql`query A { node { id } }`;
const c = gql`{ node { id } }`;
const d = gql`{ node { «idd» } }`;
const e = gql`query E { node { id } } query «E» { node { id } }`;
const f = gql`query F { ...«Missing» }`;
",
        )],
        &["unknown-field", "duplicate-operation", "unknown-fragment"],
    );
    // 型も、文書ごと。
    check(
        &[(
            "a.ts",
            "const a = gql`type A { a: Int } schema { query: A }`;
const b = gql`type A { a: Int } schema { query: A }`;
const c = gql`type B { a: Int «a»: Int }`;
",
        )],
        &["duplicate-field"],
    );
}

/// `${…}` に何が入るかは分からないので、足りないものや余るものを誤りと言わない。
#[test]
fn holes_hide_what_is_missing() {
    check_query(
        &[(
            "a.ts",
            "const a = gql`query A($id: ID!) { user(${args}) { id } node ${selection} }`;
const b = gql`query B($id: ID!) { user(id: $other) { id ${more} } }`;
const c = gql`query C { user(id: ${id}) { id } user(id: 2) { id } }`;
const d = gql`query D { ...Unknown } ${UNKNOWN}`;
const e = gql`query ${name} { node { id } } query E { node { id } }`;
const f = gql`query F { user(id: 1) { «nam» ${more} } }`;
const g = gql`query G($id: ID!) { user(id: $id) { ...Holed } }`;
const h = gql`query H { node { id } ...«Late» user { id } ${more} } ${LATE}`;
const i = gql`fragment Holed on User { friend { ${more} } }`;
const j = gql`fragment Late on User { id }`;
",
        )],
        &["unknown-field", "impossible-fragment"],
    );
    // 埋めた所がなければ、同じ誤りを言う。
    check_query(
        &[(
            "a.ts",
            "const a = gql`query A(«$id»: ID!) { «user» { id } «node» }`;",
        )],
        &["unused-variable", "missing-argument", "missing-selection"],
    );
}

/// ディスクに書いたプロジェクト `name` の、`asked` の誤りの `code` と、書かれた所。
fn in_project(name: &str, files: &[(&str, &str)], asked: &str) -> Vec<(&'static str, String)> {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("diagnostics")
        .join(name);
    std::fs::remove_dir_all(&root).ok();
    for (name, text) in files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let index = load(Folders::new([&root]), |_, _| {});
    let path = root.join(asked);
    let found = diagnose_file(&index, &support::Disk, &path, Locale::English);
    let source = std::fs::read_to_string(&path).unwrap();
    let found = found.iter();
    found
        .map(|one| (one.code, one.range.of(&source).to_owned()))
        .collect()
}

/// 設定のスキーマに入らないファイルの型は、何を指すか分からない。
#[test]
fn types_outside_the_configured_schema_are_not_checked() {
    let files = [
        (
            ".graphqlrc.yml",
            "schema: api.graphql\ndocuments: src/*.graphql",
        ),
        (
            "api.graphql",
            "type Query { me: User } type User { id: ID }",
        ),
        (
            "src/a.graphql",
            "type Local { a: Unknown b: Other @nothing } { me { id nam } }",
        ),
        (
            "near.graphql",
            "type Other { a: Unknown } extend type Lost { a: Int }",
        ),
    ];
    let field = ("unknown-field", "nam".to_owned());
    assert_eq!(in_project("role", &files, "src/a.graphql"), [field]);
    assert_eq!(in_project("role", &files, "near.graphql"), []);
}

/// 共通のファイルでは、どのスキーマでも誤りのものだけ。
#[test]
fn shared_files_are_wrong_only_when_wrong_everywhere() {
    let config = |own: &str| {
        format!("schema: [../{own}.graphql, ../types.graphql]\ndocuments: ../shared.graphql")
    };
    let (a, b) = (config("a"), config("b"));
    let files = [
        ("one/.graphqlrc.yml", &*a),
        ("two/.graphqlrc.yml", &*b),
        (
            "a.graphql",
            "type Query { me: User x: Int } type OnlyA { a: Int }",
        ),
        ("b.graphql", "type Query { me: User y: Int }"),
        ("types.graphql", "type User { id: ID a: OnlyA lost: Lost }"),
        ("shared.graphql", "query Q { me { id nam } x y }"),
    ];
    assert_eq!(
        in_project("shared", &files, "shared.graphql"),
        [("unknown-field", "nam".to_owned())]
    );
    assert_eq!(
        in_project("shared", &files, "types.graphql"),
        [("unknown-type", "Lost".to_owned())]
    );
}

/// 設定があって揃っていれば、`extend` だけで書いたルートの型も、それで全部。
#[test]
fn configured_roots_can_be_written_only_as_extensions() {
    let query = "{ me { id } lost }";
    let schema = "extend type Query { me: User } type User { id: ID }";
    let files = [("a/api.graphql", schema), ("a/q.graphql", query)];
    assert_eq!(in_project("extensions", &files, "a/q.graphql"), []);
    let mut configured = files.to_vec();
    configured.push(("a/.graphqlrc.yml", "schema: api.graphql"));
    assert_eq!(
        in_project("configured_extensions", &configured, "a/q.graphql"),
        [("unknown-field", "lost".to_owned())]
    );
    // ほかの所にもスキーマがある。
    configured[2].1 = "schema: [api.graphql, \"https://example.com/graphql\"]";
    assert_eq!(
        in_project("remote_extensions", &configured, "a/q.graphql"),
        []
    );
}

/// introspection の JSON に書かれないことのあるものは、ないと言わない。
#[test]
fn introspection_results_may_leave_things_out() {
    let query = "query Q($n: Int) { me(old: 1, id: $n) { id lost } }";
    let json = |deprecation: &str, scalar: &str| {
        let ty = |name: &str| format!(r#"{{"kind": "SCALAR", "name": "{name}"}}"#);
        let field = |name: &str, args: &str, ty: &str| {
            format!(r#"{{"name": "{name}", "args": [{args}], "type": {ty}}}"#)
        };
        let user = r#"{"kind": "OBJECT", "name": "User"}"#;
        let argument = format!(r#"{{"name": "id", "type": {}{deprecation}}}"#, ty(scalar));
        format!(
            r#"{{"__schema": {{"queryType": {{"name": "Query"}}, "types": [{},
  {{"kind": "OBJECT", "name": "Query", "fields": [{}]}},
  {{"kind": "OBJECT", "name": "User", "fields": [{}]}}], "directives": []}}}}"#,
            ty(scalar),
            field("me", &argument, user),
            field("id", "", &ty(scalar)),
        )
    };
    let ask = |name: &str, json: &str| {
        let files = [("schema.json", json), ("q.graphql", query)];
        in_project(name, &files, "q.graphql")
    };
    let mismatched = ("mismatched-variable", "$n".to_owned());
    let lost = ("unknown-field", "lost".to_owned());
    // 廃止された引数を尋ねていない。
    let found = ask("json", &json("", "String"));
    assert_eq!(found, [mismatched.clone(), lost.clone()]);
    let found = ask("json_all", &json(r#", "isDeprecated": false"#, "String"));
    let old = ("unknown-argument", "old".to_owned());
    assert_eq!(found, [old, mismatched, lost]);
    // スカラーを `Any` に置き換えた写し。
    assert_eq!(ask("json_reduced", &json("", "Any")), []);
}
