//! TypeScript などに埋め込んだ GraphQL。

use gql_taso_lsp::declarations::{Origin, declarations};
use gql_taso_lsp::embedded::{Host, sections};
use gql_taso_lsp::folders::Folders;
use gql_taso_lsp::index::{Index, summarize};
use gql_taso_lsp::resolve::{self, Symbol};
use gql_taso_lsp::syntax::ast::Definition;
use gql_taso_lsp::syntax::{ErrorKind, Language, Tree};
use gql_taso_lsp::text::TextRange;
use serde_json::json;

use client::{Client, place, project, write_file};

#[allow(dead_code, reason = "一部の項目だけを使う")]
mod client;
mod support;

const TSX: Host = Host::ScriptWithJsx;

/// 見つけた GraphQL の内容。
fn found(source: &str, host: Host) -> Vec<&str> {
    let sections = sections(source, host);
    let texts = sections.iter().map(|section| section.range.of(source));
    texts.collect()
}

/// `source` の `«…»` が、ちょうど見つかること。
fn check(source: &str, host: Host) {
    let marked = support::marked(source);
    let sections = sections(&marked.text, host);
    let ranges: Vec<_> = sections.iter().map(|section| section.range).collect();
    assert_eq!(ranges, marked.ranges, "{source}");
}

fn embedded(source: &str) -> Tree {
    Tree::parse(source, Language::Embedded(TSX))
}

/// テンプレートの中に書いた文書。
fn template(document: &str) -> Tree {
    embedded(&format!("gql`{document}`"))
}

fn errors(tree: &Tree) -> Vec<(&str, ErrorKind)> {
    let errors = tree.errors.iter();
    errors
        .map(|error| (error.range.of(&tree.source), error.kind))
        .collect()
}

#[test]
fn every_way_of_writing_is_found() {
    for source in [
        "const a = gql`«{ a }»`;",
        "const a = gql\n  `«{ a }»`;",
        "const a = gql/* x */`«{ a }»`;",
        "graphql`«{ a }»`",
        "graphql.experimental`«{ a }»`",
        "apollo.gql`«{ a }»`",
        "gql(`«{ a }»`)",
        "gql(\n  // the query\n  `«{ a }»`,\n  [F],\n)",
        "graphql(/* GraphQL */ `«{ a }»`)",
        "gql(\"«{ a }»\") + gql('«query A { a }»')",
        "gql<A, B<C>>`«{ a }»`",
        "gql<{ a: () => void; b: 'x>' }>(`«{ a }»`)",
        "f(/* GraphQL */ `«{ a }»`, /*graphql*/`«{ b }»`)",
        "const typeDefs = `«#graphql\n  type A { a: Int }\n»`",
        "const typeDefs = `«\n  #graphql\n  type A { a: Int }»`",
        "gql``",
    ] {
        let source = source.replace("gql``", "gql`«»`");
        check(&source, TSX);
        check(&source, Host::Script);
    }
}

#[test]
fn other_strings_are_left_alone() {
    for source in [
        "sql`{ a }` + gqlx`{ a }` + mygql`{ a }`",
        "import gql from 'graphql-tag'; `{ a }`",
        "gql.query('getShop', () => `{ a }`)",
        "gql.query(`getShop`)",
        "gql(name, `{ a }`)",
        "gql[`{ a }`]",
        "const x = { gql: `{ a }` }",
        "gql < a; `{ a }`",
        "graphql('./schema.graphql')",
        "graphql('/users/{id}')",
        // 位置がずれる。
        r#"gql("{ a(b: \"c\") }")"#,
        // 文書の一部しか分からない。
        "gql(`query { ` + fields + `}`)",
        "gql('query { ' + '}')",
        "/* GraphQL */ `query {` + /* GraphQL */ `}`",
        "octokit.graphql(`{ a }`)",
        "/* GraphQL */ f(`{ a }`)",
        "`#graphqls { a }`",
        "// gql`{ a }`",
        "/* gql`{ a }` */",
        "'gql`{ a }`'",
        "`gql\\`{ a }\\``",
        "/gql`{ a }`/",
        // 閉じていない。
        "gql`{ a }",
        "gql('{ a }\n",
    ] {
        assert_eq!(found(source, TSX), [""; 0], "{source}");
        assert_eq!(found(source, Host::Script), [""; 0], "{source}");
    }
}

/// 引用符とバッククォートの対応を失わせうるもの。後ろの GraphQL が見つかれば、迷子になっていない。
#[test]
fn quotes_in_other_tokens_do_not_confuse() {
    for source in [
        // 文字列とコメント。
        r#"'\'`' + "\"`" + '\\'"#,
        "'a\\\n`b'",
        "'a\\\r\n`b'",
        "// don't `\n",
        "/* don't ` // */",
        "#!/usr/bin/env node `\n",
        // 閉じていない文字列は、行の終わりまで。
        "const a = 'don`t\n",
        // テンプレート。
        "`'${ `\"${ '`' }` }'`",
        "`${ { a: `}` }.a }'`",
        "`\\`\\${'`",
        "`$'$`",
        "`${ () => { if (a) { return `'` } } }`",
        // 正規表現。
        "/'/",
        "a = /[/'`]/g",
        "a = /\\/'/.test(b)",
        "if (a) /'/.test(b)",
        "while (a(b)) /`/.exec(c)",
        "return /'/",
        "x => /'/",
        "{ a }\n/'/.test(b)",
        "[/'/, /`/]",
        "a ? /'/ : /`/",
        "a && /'/",
        "!/'/.test(a)",
        "typeof /'/",
        "for (const a of /'/[b]) c",
        "else /'/",
        // 割り算。
        "a / b; '/`'",
        "a() / 2 + '/`'",
        "a[0] / 2 + '/`'",
        "(a + b) / 2 + '/`'",
        "a++ / 2 + '/`'",
        "a! / 2 + '/`'",
        "1 / 2 + '/`'",
        "1.5e3 / 2 + '/`'",
        "'a' / 2 + '/`'",
        "`a` / 2 + '/`'",
        "a.return / 2 + '/`'",
        "a?.in / 2 + '/`'",
        "x = { a: 1 } / 2 + '/`'",
        "f({ a: 1 }.a / 2, '/`')",
        "/a/g / 2 + '/`'",
        "a /= 2; '/`'",
        "of / 2 + '/`'",
        // 閉じない正規表現は、割り算とみなす。
        "a = / 2\n'`'",
        // 括弧の対応が崩れた書きかけ。
        "f({ a: [ } )",
        "} ) ]",
    ] {
        for host in [TSX, Host::Script] {
            check(&format!("{source}\n;gql`«{{ a }}»`;"), host);
        }
    }
}

#[test]
fn jsx_text_is_not_code() {
    for source in [
        "return <p>don't</p>",
        "return <p>`</p>",
        "return <p>// `</p>",
        "return (\n<A>\n  it's <b>`</b> /* ' */\n</A>\n)",
        "return <></>",
        "return <>don't <><br/>`</></>",
        "return <A b=\"it's\" c='`' d={`'`} e={() => <i>'</i>} f/>",
        "return <A b=\"\\\" c='`'></A>",
        "return <A b=<i>'</i> />",
        "return <A {...b} // don't\n />",
        "return <a.b-c:d e-f=\"'\">'</a.b-c:d>",
        "return <A<B<string>> c=\"`\">'</A>",
        "return <A>{/* don't ` */}{a ? <b>'</b> : \"'\"}'</A>",
        "return <A>{a.map((b) => { return <li key={b}>'{b}`</li> })}'</A>",
        "a && <p>'</p>",
        "[<p>'</p>, <p>`</p>]",
        "() => <p>'</p>",
        "a ? <p>'</p> : <p>`</p>",
        "return <p>'</p >",
        "return <A>'</A> / 2",
        // 閉じていない内側の要素は、外側と一緒に閉じる。
        "return <div><p>'</div>",
    ] {
        check(&format!("{source}\n;gql`«{{ a }}»`;"), TSX);
    }
    check(
        "return <A q={gql`«{ a }»`}>gql`{{ b: gql`«{ b }»` }}</A>",
        TSX,
    );
}

#[test]
fn types_are_not_jsx() {
    for source in [
        "const a = <T,>(b: T) => '`'",
        "const a = <T, U>(b: T) => '`'",
        "const a = <T extends B>(b: T) => '`'",
        "const a = <const T,>(b: T) => '`'",
        "const a = <T = B,>(b: T) => '`'",
        "type A = <T>(b: T) => '`'",
        "type A = { b: <T>(b: T) => T; c: '`' }",
        "useState<() => '`'>(a)",
        "useState<<T>() => T>(a) + '`'",
        "a < b; c > '`'",
        "if (a <b && c> d) '`'",
        "new Map<string, '`'>()",
        "class A<T> extends B<T> { c = '`' }",
        "function a(): Promise<B> { return '`' }",
        "const { a } = of<string>('`')",
    ] {
        for host in [TSX, Host::Script] {
            check(&format!("{source}\n;gql`«{{ a }}»`;"), host);
        }
    }
    // `.ts` の `<A>b` は、型の変換。
    check("const a = <A>'`';\n</A>\ngql`«{ a }»`", Host::Script);
}

#[test]
fn only_the_scripts_of_components_are_read() {
    for source in [
        "<script>\ngql`«{ a }»`\n</script>",
        "<script setup lang=\"ts\">\nconst a = <A>b; gql`«{ a }»`\n</script>\n<p>gql`{ b }`</p>",
        "<SCRIPT lang=ts>gql`«{ a }»`</SCRIPT >",
        "<template><p>don't gql`{ b }`</p></template>\n<script>gql`«{ a }»`</script>",
        "<!-- <script>gql`{ b }`</script> --><script>gql`«{ a }»`</script>",
        "<script src=\"gql.js\" /><script a=\">\">gql`«{ a }»`</script>",
        "<script context=\"module\">gql`«{ a }»`</script><script>gql`«{ b }»`</script>",
        "<script lang=\"tsx\">() => <p>'</p>; gql`«{ a }»`</script>",
        // 閉じないものは、`</script>` を越えない。
        "<script>'`${ gql`</script><script>gql`«{ a }»`</script>",
        "<scripts>gql`{ b }`</scripts>",
        "<script>gql`«{ a }»`",
        "<!-- gql",
        "<script gql",
    ] {
        check(source, Host::Component);
    }
}

#[test]
fn documents_can_be_nested() {
    let source = "gql`query A { a } ${ gql`fragment F on A { b }` } query B { c } # x`";
    let tree = embedded(source);
    assert_eq!(errors(&tree), []);
    let texts: Vec<_> = tree
        .document
        .definitions
        .iter()
        .map(|definition| definition.range().of(source))
        .collect();
    let expected = ["query A { a }", "fragment F on A { b }", "query B { c }"];
    assert_eq!(texts, expected);
    let at = |needle: &str| u32::try_from(source.find(needle).unwrap()).unwrap();
    let section = |needle| {
        tree.section_at(at(needle))
            .map(|section| section.range.start)
    };
    assert_eq!(section("query A"), Some(4));
    assert_eq!(section("query B"), Some(4));
    assert_eq!(section("fragment"), Some(at("fragment")));
    assert_eq!(section(" gql`frag"), None);
    assert_eq!(section("gql`query"), None);
    // カーソルは、囲みの記号のすぐ内側にも置ける。
    assert!(tree.section_at(4).is_some() && tree.section_at(3).is_none());
    let end = u32::try_from(source.len()).unwrap() - 1;
    assert!(tree.section_at(end).is_some() && tree.section_at(end + 1).is_none());
    assert_eq!(tree.comments[0].of(source), "# x");
}

/// `${…}` の所には、要るものが書かれているとみなす。
#[test]
fn unknown_parts_are_not_errors() {
    for document in [
        "${A}",
        "${A}${B}\n${C}",
        "query A { a ...F }\n${F}",
        "${F}\nquery A { a }",
        "${F}query A { a }",
        "${F}\n{ a }",
        "${kind} A($b: Int) { a }",
        "${kind} A { a }\nquery B { b }",
        "query ${name} { a }",
        "query A${suffix}($a: Int) { a }",
        "query A(${variables}) { a }",
        "query A($a: Int, ${variables}) { a }",
        "query A ${variables} { a }",
        "query A($a: ${type}! = 1, $b: [${type}!]!, $c: Int = ${value}) { a }",
        "query A($${name}: Int) { a(b: $${name}) }",
        "query A ${all}",
        "query A { ${fields} }",
        "query A { a ${fields} b }",
        "query A { a\n${fields}\nb }",
        "query A { ${field}(id: 1) { b } c }",
        "query A { ${a} ${b} { c } }",
        "query A { ${a}: b, c: ${d} { e } }",
        "query A { ${prefix}Name user${suffix} { id } a${b}c${d} }",
        "query A { a ${arguments} { b } }",
        "query A { a(b: 1) ${directive} { b } }",
        "query A { a(${arguments}) { b } }",
        "query A { a(b: ${value}, ${name}: 1, c: \"${text}\", d: [${items}, 2], e: {${f}: 1, g: ${h}}) }",
        "query A { a(b: -${value}, c: 1${zeros}, d: \"\"\"${\"\\\"\\n\"}\"\"\", ${k}: $v, e: 1) }",
        "query A { a @${directive} b @include(if: ${flag}) }",
        "query A { ...${fragment} ... on ${type} { b } ... ${on} { c } }",
        "query A { a ${rest}",
        "fragment ${name} on ${type} { a }",
        "fragment F ${on} { a }",
        "type A { ${fields} }",
        "type A { a: ${type}! b(${arguments}): [${type}] ${name}(a: Int = 1): Int! @x c: Int }",
        "type A implements ${interface} { a: Int }",
        "type A ${directives} { a: Int }",
        "extend type A ${directives}",
        "union U = ${a} | B",
        "union U = A ${rest}",
        "enum E { A ${values} }",
        "input I { ${a}: Int = 1, b: Int = ${value} }",
        "schema { query: ${query} ${rest} }",
        "directive @${name}(${arguments}) on ${location} | FIELD",
        "${base}\ntype A { a: Int }\n${rest}",
        "# ${comment}\n{ a } # ${`\n`}",
    ] {
        let tree = template(document);
        assert_eq!(tree.sections[0].range.of(&tree.source), document);
        assert_eq!(errors(&tree), [], "{document}");
        assert!(tree.has_holes(tree.sections[0].range), "{document}");
    }
}

/// `${…}` があっても、離れた所の誤りは分かる。
#[test]
fn errors_away_from_unknown_parts_are_reported() {
    for (document, expected) in [
        ("${F} query A { a(b: ) c }", ")"),
        ("query A { ${fields} } query B { a: }", "}"),
        ("query A { a(b: ${b}) c(d) }", ")"),
        ("query A { a ?\n${fields} }", "?"),
        ("${F}\nfoo", ""),
    ] {
        let tree = template(document);
        let texts: Vec<_> = errors(&tree).iter().map(|error| error.0).collect();
        let expected = Some(expected).filter(|text| !text.is_empty());
        assert_eq!(texts, Vec::from_iter(expected), "{document}");
    }
}

#[test]
fn names_beside_unknown_parts_are_kept() {
    let source =
        "gql`query A($id: ID) { user${x} { id } ${a}(b: $id) { c } post ${args} { title } }`";
    let tree = embedded(source);
    let index = support::index(&[(
        "s.graphql",
        "type Query { user: Query post: Post } type Post { title: Int }",
    )]);
    let schema = index.schema(&support::path("a.ts"));
    let mut names = Vec::new();
    resolve::walk(&tree, schema, |occurrence| names.push(occurrence.symbol));
    let field = |owner, name| Symbol::Field { owner, name };
    let id = Symbol::Variable {
        definition: 4,
        name: "id",
    };
    // `user${x}` を `user` と読み違えない。
    assert_eq!(
        names,
        [
            Symbol::Operation("A"),
            id,
            Symbol::Type("ID"),
            field(None, "id"),
            field(None, "c"),
            field(Some("Query"), "post"),
            field(Some("Post"), "title"),
        ]
    );
    let Definition::Operation(operation) = &tree.document.definitions[0] else {
        panic!("操作でない");
    };
    assert!(tree.has_holes(operation.range));
    assert!(!tree.has_holes(operation.variables_range.unwrap()));
}

/// GraphQL が受け取るのは、JavaScript のエスケープを置き換えた後のもの。
#[test]
fn escapes_of_templates_are_accepted() {
    for document in [
        r#"{ a(b: "\\"c\\" \\\\ \\n \\u3042") }"#,
        r#"{ a(b: "\"c\"", d: "\\d \` \${e} \n") }"#,
        r#"{ a(b: "c\\") }"#,
        r#"{ a(b: \"c\") }"#,
        "{ a }\\n",
        "{\\n  a\\t\\\n b }",
        "query A(\\$a: Int) { a(b: \\$a) }",
        "\"\"\"\\`a\\` \\\\\"\"\" b\"\"\" type A { a: Int }",
        "# \\` \\${a}\n{ a }",
        "#graphql\\n{ a }",
    ] {
        let tree = template(document);
        assert_eq!(errors(&tree), [], "{document}");
        assert_eq!(tree.document.definitions.len(), 1, "{document}");
    }
    let tree = template(r"{ a \` b }");
    assert_eq!(errors(&tree), [(r"\`", ErrorKind::UnexpectedCharacter)]);
    // 普通の文字列では、`.graphql` と同じ。
    let tree = embedded("gql('{ a(b: \"c) }')");
    let kinds: Vec<_> = errors(&tree).iter().map(|error| error.1).collect();
    assert!(kinds.contains(&ErrorKind::UnterminatedString), "{kinds:?}");

    let source =
        "gql`type A { \"use \\`b\\`\" a: Int @deprecated(reason: \"\\\\\"x\\\\\" \\`b\\`\") }`";
    let summary = summarize(&embedded(source));
    let field = &summary.types[0].fields[0];
    assert_eq!(field.deprecated.as_deref(), Some("\"x\" `b`"));
}

/// スキーマの一部が分からなければ、知らない名前を誤りと言えない。フラグメントを足すだけなら、関わらない。
#[test]
fn unknown_parts_of_schemas_are_remembered() {
    for (document, is_broken) in [
        ("query A { a } ${F}", false),
        ("${F}", false),
        ("type A { a: Int }", false),
        ("type A { a: Int ${fields} }", true),
        ("${base} type A { a: Int }", true),
    ] {
        assert_eq!(
            summarize(&template(document)).is_broken,
            is_broken,
            "{document}"
        );
    }
}

#[test]
fn definitions_are_found_from_components() {
    let index = support::fixture("typescript");
    let files: Vec<_> = index.files().collect();
    let names = files.iter().map(|(path, _)| path.file_name().unwrap());
    let names: Vec<_> = names.map(|name| name.to_str().unwrap()).collect();
    assert_eq!(
        names,
        [
            "schema.graphql",
            "PostList.vue",
            "UserCard.tsx",
            "client.ts",
            "fragments.ts",
            "typeDefs.js",
        ]
    );
    let mut count = 0;
    for (path, _) in files {
        let tree = gql_taso_lsp::project::read_tree(path).unwrap();
        assert_eq!(errors(&tree), [], "{}", path.display());
        let schema = index.schema(path);
        let origin = Origin {
            index: &index,
            sources: &support::Disk,
            path,
            tree: &tree,
        };
        resolve::walk(&tree, schema, |occurrence| {
            let written = matches!(
                occurrence.symbol,
                Symbol::Type("Int" | "ID" | "String" | "Boolean") | Symbol::Directive("include")
            );
            if !written && !occurrence.symbol.name().starts_with("__") {
                let places = declarations(occurrence, &origin);
                let is_known =
                    !places.is_empty() || occurrence.symbol == Symbol::Directive("include");
                assert!(is_known, "{}: {:?}", path.display(), occurrence.symbol);
                count += 1;
            }
        });
    }
    assert!(count > 60, "{count}");
}

/// どこで切れても、どの 1 文字が消えても増えても、落ちずに終わり、範囲は文書の中に収まる。
#[test]
fn any_damage_is_survived() {
    let sources = [
        (include_str!("fixtures/typescript/src/UserCard.tsx"), TSX),
        (
            include_str!("fixtures/typescript/src/client.ts"),
            Host::Script,
        ),
        (
            include_str!("fixtures/typescript/src/PostList.vue"),
            Host::Component,
        ),
        (
            "gql`query A${b}(${c}: 1) { あ${`${gql`{ \\あ }`}`} \"\\\\\\\"${d}\" 1${e} }` <A b='`'>`\\</A>",
            TSX,
        ),
    ];
    for (source, host) in sources {
        for (at, character) in source.char_indices() {
            let (cut, rest) = (&source[..at], &source[at..]);
            let without = format!("{cut}{}", &rest[character.len_utf8()..]);
            let mut texts = vec![cut.to_owned(), rest.to_owned(), without];
            texts.extend(
                ["`", "'", "\\", "${", "}", "<", "/"].map(|more| format!("{cut}{more}{rest}")),
            );
            for text in texts {
                survives(text, host);
            }
        }
    }
}

fn survives(text: String, host: Host) {
    let tree = Tree::parse(text, Language::Embedded(host));
    let source = &tree.source;
    let is_whole = |range: TextRange| {
        source
            .get(range.start as usize..range.end as usize)
            .is_some()
    };
    let is_inside = |range: TextRange| {
        let mut sections = tree.sections.iter();
        is_whole(range) && sections.any(|section| section.range.contains_range(range))
    };
    for section in &tree.sections {
        assert!(is_whole(section.range), "{source}");
        let is_inner = |hole: &TextRange| is_whole(*hole) && section.range.contains_range(*hole);
        assert!(section.holes.iter().all(is_inner), "{source}");
        assert!(
            section.holes.is_sorted_by(|a, b| a.end <= b.start),
            "{source}"
        );
    }
    let definitions = tree.document.definitions.iter().map(Definition::range);
    let errors = tree.errors.iter().map(|error| error.range);
    let mut ranges = definitions
        .chain(errors)
        .chain(tree.comments.iter().copied());
    assert!(ranges.all(is_inside), "{source}");
    let schema = support::schema("type Query { a: Int }");
    resolve::walk(&tree, &schema, |occurrence| {
        assert!(is_inside(occurrence.range), "{source}");
        assert!(!occurrence.symbol.name().is_empty(), "{source}");
    });
}

/// 対にならない記号が続いても、終わりまで読める。スタックもあふれない。
#[test]
fn long_inputs_end() {
    for part in [
        "<a b={",
        "<a>",
        "</a>",
        "`${",
        "(",
        "}",
        "(}",
        "/[",
        "a</",
        "gql<",
        "gql<a>(",
        "<a b=<",
        "<a '",
        "gql`${",
        "/*",
        "`#graphql`+",
        "<!--",
        "<script>",
        "gql(`a`/**/",
        "{<a>{",
        "gql`{a(b:\"\\\\\"${c}",
        "x\"",
    ] {
        let source = format!("gql {}", part.repeat(200_000 / part.len()));
        for host in [TSX, Host::Script, Host::Component] {
            drop(Tree::parse(source.as_str(), Language::Embedded(host)));
        }
    }
    let inner = format!("gql`{}`", "${a} {b ".repeat(20_000));
    drop(embedded(&inner));
}

const SCHEMA: &str = "type Query { user(id: ID!): User }\ntype User { id: ID! }\n";
const QUERY: &str = "// あ😀\nconst Q = gql`query A { user(id: 1) { id } }`; user();\n";

#[test]
fn the_server_answers_only_inside_graphql() {
    let files = [
        ("schema.graphql", SCHEMA),
        ("a.ts", QUERY),
        ("plain.ts", "const user = 1;\n"),
    ];
    let root = project("embedded", &files);
    let mut client = Client::open(&root, &json!({}));
    let path = root.join("a.ts");
    let inside = place(QUERY, "user(id");
    // 閉じたまま尋ねられても、開いていても同じ。
    assert_eq!(
        client.defined(&path, inside),
        [("schema.graphql".into(), 0)]
    );
    client.did_open_as("typescript", &path, QUERY);
    assert_eq!(
        client.defined(&path, inside),
        [("schema.graphql".into(), 0)]
    );
    for outside in ["const", "gql", "user()", "// "] {
        assert_eq!(
            client.definition(&path, place(QUERY, outside)),
            json!(null),
            "{outside}"
        );
    }
    assert_eq!(client.diagnostics(&path), []);
    let plain = root.join("plain.ts");
    client.did_open_as("typescript", &plain, "const user = 1;\n");
    assert_eq!(client.definition(&plain, (0, 7)), json!(null));
    assert_eq!(client.diagnostics(&plain), []);
    // 後から書かれ、また消える。
    client.did_change(&plain, &json!([{"text": "\ngql`fragment F on User { id`"}]));
    assert_eq!(
        client.diagnostics(&plain),
        [(1, "`{` が閉じていない".to_owned())]
    );
    let used = "gql`{ user(id: 1) { ...F } }`";
    client.did_change(&path, &json!([{"text": used}]));
    assert_eq!(
        client.defined(&path, place(used, "F }")),
        [("plain.ts".into(), 1)]
    );
    client.did_change(&plain, &json!([{"text": "const user = 1;\n"}]));
    assert_eq!(client.definition(&path, place(used, "F }")), json!([]));
    assert_eq!(client.diagnostics(&plain), []);
    // 閉じると、ディスクの内容に戻る。
    client.did_close(&path);
    assert_eq!(
        client.defined(&path, inside),
        [("schema.graphql".into(), 0)]
    );
}

#[test]
fn unsaved_documents_are_read_by_their_language() {
    let root = project("embedded_unsaved", &[("schema.graphql", SCHEMA)]);
    let mut client = Client::open(&root, &json!({}));
    let script = "gql`{ user(id: 1) { id }`";
    let component = format!("<script>\n{script}\n</script>");
    for (n, (language, text, line)) in [
        ("typescript", script, 0),
        ("typescriptreact", script, 0),
        ("javascript", script, 0),
        ("javascriptreact", script, 0),
        ("vue", component.as_str(), 1),
        ("svelte", component.as_str(), 1),
    ]
    .into_iter()
    .enumerate()
    {
        let unsaved = format!("untitled:Untitled-{n}");
        let unsaved = std::path::Path::new(&unsaved);
        client.did_open_as(language, unsaved, text);
        let expected = (line, "`{` が閉じていない".to_owned());
        assert_eq!(client.diagnostics(unsaved), [expected], "{language}");
        let place = place(text, "user");
        assert_eq!(
            client.defined(unsaved, place),
            [("schema.graphql".into(), 0)]
        );
        client.did_close(unsaved);
        assert_eq!(client.diagnostics(unsaved), []);
    }
}

#[test]
fn changes_on_the_disk_are_followed() {
    let root = project("embedded_watched", &[("schema.graphql", SCHEMA)]);
    let mut client = Client::open(&root, &json!({}));
    let path = root.join("a.graphql");
    let text = "{ user(id: 1) { ...F } }";
    client.did_open(&path, text);
    let fragment = root.join("src/f.tsx");
    let defined = |client: &mut Client| {
        let found = client.definition(&path, place(text, "F }"));
        found.as_array().unwrap().len()
    };
    assert_eq!(defined(&mut client), 0);
    write_file(&fragment, "gql`fragment F on User { id }`");
    client.file_changed(&fragment, 1);
    assert_eq!(defined(&mut client), 1);
    write_file(&fragment, "// gql");
    client.file_changed(&fragment, 2);
    assert_eq!(defined(&mut client), 0);
    let built = root.join("dist/f.js");
    write_file(&built, "gql`fragment F on User { id }`");
    client.file_changed(&built, 1);
    assert_eq!(defined(&mut client), 0);
}

/// 作業フォルダーに、GraphQL のないファイルは入れない。
#[test]
fn only_files_with_graphql_are_indexed() {
    let query = "gql`{ a }`";
    let root = project(
        "embedded_files",
        &[
            ("a.ts", query),
            ("b.ts", "const gql = 1;"),
            ("c.min.js", query),
            ("dist/d.js", query),
            ("dist/e.graphql", "type A { a: Int }"),
            ("src/build/deep/f.tsx", query),
            ("src/g.svelte", "<script>gql`{ a }`</script>"),
            (".next/h.js", query),
        ],
    );
    let folders = Folders::new([&root]);
    let files = gql_taso_lsp::project::source_files_in(&folders);
    let index = Index::new(
        folders,
        gql_taso_lsp::project::summarize_files(files, || {}),
    );
    let names = index
        .files()
        .map(|(path, _)| path.strip_prefix(&root).unwrap());
    let names: Vec<_> = names.map(|name| name.to_str().unwrap()).collect();
    assert_eq!(names, ["a.ts", "dist/e.graphql", "src/g.svelte"]);
}
