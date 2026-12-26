//! 整形。

use gql_taso_lsp::embedded::Section;
use gql_taso_lsp::formatting::{Edit, Options, Unformatted, apply, format};
use gql_taso_lsp::syntax::lexer::{Kind, lex};
use gql_taso_lsp::text::TextRange;

#[allow(dead_code, reason = "一部の項目だけを使う")]
mod client;
mod support;
use client::{Client, project, uri};
use serde_json::{Value, json};
use support::{marked, parse};

const SINK: &str = include_str!("fixtures/syntax/kitchen_sink.graphql");

const SPACES: Options = Options {
    tab_width: 2,
    uses_tabs: false,
};

fn edits(source: &str) -> Vec<Edit> {
    format(&parse(source), None, SPACES).unwrap_or_else(|_| panic!("整形しない:\n{source}"))
}

/// 整形した結果。もう一度整形しても変わらないことも確かめる。
fn formatted(source: &str) -> String {
    let output = apply(source, &edits(source));
    assert_eq!(edits(&output), [], "2 度目で変わる:\n{output}");
    output
}

#[track_caller]
fn check(source: &str, expected: &str) {
    assert_eq!(formatted(source), expected, "{source}");
}

fn comments(source: &str) -> Vec<&str> {
    let tree = parse(source);
    let comments = tree.comments.iter();
    comments
        .map(|comment| comment.of(source).trim_end())
        .collect()
}

#[test]
fn operations_are_laid_out() {
    check("{a,b c}", "{\n  a\n  b\n  c\n}\n");
    check("query{a}", "query {\n  a\n}\n");
    check("query($a:Int){a}", "query ($a: Int) {\n  a\n}\n");
    check(
        "query Q($a:Int=1@d,$b:[ID!]!)@x@y{n:f(a:$a,b:{c:[1,2],d:{}},e:[])@z{...F@y ...on T{a}...{b}}}",
        "query Q($a: Int = 1 @d, $b: [ID!]!) @x @y {
  n: f(a: $a, b: { c: [1, 2], d: {} }, e: []) @z {
    ...F @y
    ... on T {
      a
    }
    ... {
      b
    }
  }
}
",
    );
    check("{a{}}", "{\n  a {}\n}\n");
}

#[test]
fn definitions_are_laid_out() {
    check(
        "\"d\"type A implements&B&C@x{\"f\"a(b:Int=1 c:Int):Int!@y b:[A]}",
        "\"d\"
type A implements B & C @x {
  \"f\"
  a(b: Int = 1, c: Int): Int! @y
  b: [A]
}
",
    );
    check(
        "schema{query:Q}extend schema@a extend type A@b union U=|A|B enum E{A B@c}input I{a:Int=1}\
         scalar S@d directive@a(b:Int)repeatable on|FIELD|QUERY",
        "schema {
  query: Q
}
extend schema @a
extend type A @b
union U = A | B
enum E {
  A
  B @c
}
input I {
  a: Int = 1
}
scalar S @d
directive @a(b: Int) repeatable on FIELD | QUERY
",
    );
}

#[test]
fn long_lines_are_broken() {
    let name = "a".repeat(24);
    check(
        &format!("{{ f({name}: 1, b: {{ {name}: [1, 2], c: 2 }}) }}"),
        &format!("{{\n  f({name}: 1, b: {{ {name}: [1, 2], c: 2 }})\n}}\n"),
    );
    check(
        &format!("{{ f({name}: 1, bcdef: {{ {name}: [1, 2], c: 2 }}) }}"),
        &format!("{{\n  f(\n    {name}: 1\n    bcdef: {{ {name}: [1, 2], c: 2 }}\n  )\n}}\n"),
    );
    check(
        &format!("union U = {name} | {name} | {name}"),
        &format!("union U =\n  | {name}\n  | {name}\n  | {name}\n"),
    );
    check(
        &format!("type A implements {name} & {name} & {name} {{ a: Int }}"),
        &format!("type A implements {name} &\n  {name} &\n  {name} {{\n  a: Int\n}}\n"),
    );
    check(
        &format!("type A {{ a: Int @{name} @{name} @{name} }}"),
        &format!("type A {{\n  a: Int\n    @{name}\n    @{name}\n    @{name}\n}}\n"),
    );
    // 日本語は、1 文字で 2 桁。
    check(
        &format!("{{ f(a: \"{}\") }}", "あ".repeat(34)),
        &format!("{{\n  f(a: \"{}\")\n}}\n", "あ".repeat(34)),
    );
    check(
        &format!("{{ f(a: \"{}\") }}", "あ".repeat(36)),
        &format!("{{\n  f(\n    a: \"{}\"\n  )\n}}\n", "あ".repeat(36)),
    );
}

#[test]
fn blank_lines_are_kept_up_to_one() {
    check(
        "\n\n{\n\n  a\n\n\n  b\n  c\n\n}\n\n\n\n{ d }\n\n\n",
        "{\n  a\n\n  b\n  c\n}\n\n{\n  d\n}\n",
    );
    check(
        "{ a(b: 1,\n\n c: 2) }",
        "{\n  a(\n    b: 1\n\n    c: 2\n  )\n}\n",
    );
}

#[test]
fn comments_stay_where_they_are() {
    check(
        "# 1\n\n\n# 2\n{ # 3\n a # 4\n # 5\n\n # 6\n b(c: 1 # 7\n) # 8\n # 9\n}\n# 10",
        "# 1

# 2
{
  # 3
  a # 4
  # 5

  # 6
  b(
    c: 1 # 7
  ) # 8
  # 9
}
# 10
",
    );
    check(
        "{ a(b: [ # 1\n\n # 2\n], c: { # 3\n}) { # 4\n} }",
        "{
  a(
    b: [
      # 1

      # 2
    ]
    c: {
      # 3
    }
  ) {
    # 4
  }
}
",
    );
    // 行末の空白は、コメントの中身ではない。
    check("# a  \n{ a }", "# a\n{\n  a\n}\n");
}

#[test]
fn ignored_parts_are_left_alone() {
    check(
        "type A {\n  # prettier-ignore\n  a( b:   Int\n  ):   Int\n  c  :  Int\n}",
        "type A {\n  # prettier-ignore\n  a( b:   Int\n  ):   Int\n  c: Int\n}\n",
    );
}

#[test]
fn strings_keep_their_values() {
    check(
        "\"\"\"a\"\"\"\ntype A {\n      \"\"\"\n      b\n\n        c \\\"\"\"\n      \"\"\"\n      a: Int }",
        "\"\"\"
a
\"\"\"
type A {
  \"\"\"
  b

    c \\\"\"\"
  \"\"\"
  a: Int
}
",
    );
    check("\"\"\"\"\"\" scalar A", "\"\"\"\n\"\"\"\nscalar A\n");
    check(
        r#"{ a(b: "\u{1F600}\t\u3042") }"#,
        "{\n  a(b: \"\\u{1F600}\\t\\u3042\")\n}\n",
    );
    // 中身の前後の空白も、値の一部。
    check("\"\"\" a \"\"\" scalar A", "\"\"\" a \"\"\"\nscalar A\n");
    check(
        "\"\"\"  a\"\n\"\"\" scalar A",
        "\"\"\"  a\"\n\"\"\"\nscalar A\n",
    );
    check(
        "\"\"\"\na  \n    \nb\n\"\"\" scalar A",
        "\"\"\"\na  \n    \nb\n\"\"\"\nscalar A\n",
    );
    // コメントを、文字列の中に入れない。
    check(
        "{ a(b # c\n: \"\"\"\nd\n\"\"\") }",
        "{\n  a(\n    b: # c\n    \"\"\"\n    d\n    \"\"\"\n  )\n}\n",
    );
}

#[test]
fn newlines_and_the_mark_of_the_encoding_are_kept() {
    check(
        "\u{feff}type A {\r\n    \"\"\"\r\n    a\r\n    b\r\n    \"\"\"\r\n    a:Int # c\r\n}\r\n",
        "\u{feff}type A {\r\n  \"\"\"\r\n  a\r\n  b\r\n  \"\"\"\r\n  a: Int # c\r\n}\r\n",
    );
}

#[test]
fn the_indent_is_asked_by_the_client() {
    let tree = parse("{ a { b } }");
    let with = |options| apply(&tree.source, &format(&tree, None, options).unwrap());
    let tabs = Options {
        tab_width: 4,
        uses_tabs: true,
    };
    assert_eq!(with(tabs), "{\n\ta {\n\t\tb\n\t}\n}\n");
    let wide = Options {
        uses_tabs: false,
        ..tabs
    };
    assert_eq!(with(wide), "{\n    a {\n        b\n    }\n}\n");
    let extreme = Options {
        tab_width: usize::MAX,
        ..wide
    };
    assert!(with(extreme).len() < 200);
}

#[test]
fn broken_documents_are_left_alone() {
    for source in ["{ a", "type A { a: }", "{ a(b: \"c) }", "query { a } }"] {
        assert_eq!(
            format(&parse(source), None, SPACES),
            Err(Unformatted::Unsure),
            "{source}"
        );
    }
    for source in ["", "\n\n", "# a\n"] {
        assert_eq!(edits(source), [], "{source:?}");
    }
}

#[test]
fn edits_are_small() {
    let found = edits("type A {\n  a: Int\n    b:Int\n  c: Int\n}\n");
    let found: Vec<_> = found
        .iter()
        .map(|edit| (edit.range.start, edit.range.end, &*edit.text))
        .collect();
    assert_eq!(found, [(20, 22, ""), (24, 24, " ")]);
    // コメントや文字列が動いても、変わらない行には触れない。
    let source = "type A {\n   # a\n  # b\n  \"\"\"\n   c\n  d\n  \"\"\"\n  a: Int\n}\n";
    let found = edits(source);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].range, TextRange::new(11, 12));
}

#[test]
fn only_the_asked_range_changes() {
    for (source, expected) in [
        (
            "type A {\n«    a:Int\n»    b:Int\n}",
            "type A {\n  a: Int\n    b:Int\n}",
        ),
        ("{ a(b:1«,c:2») }", "{ a(b:1, c: 2) }"),
        // `"""` の中は、一部だけを変えない。
        (
            "type A {\n    \"\"\"\n«    a\n»    \"\"\"\n    a: Int\n}\n",
            "type A {\n    \"\"\"\n    a\n    \"\"\"\n    a: Int\n}\n",
        ),
        // コメントの動く先が外なら、動かさない。
        ("{ a(b« # 1\n »: 1) }", "{ a(b # 1\n : 1) }"),
    ] {
        let marked = marked(source);
        let found = format(&parse(&marked.text), Some(marked.ranges[0]), SPACES).unwrap();
        assert_eq!(apply(&marked.text, &found), expected, "{source}");
    }
}

/// 範囲をどこで切っても、字句とコメントは変わらず、範囲の外の文字も変わらない。
#[test]
fn any_range_is_safe() {
    let source = commented(&words(SINK), " ");
    let tree = parse(&source);
    let ends: Vec<u32> = (0..=source.len())
        .filter(|at| source.is_char_boundary(*at))
        .step_by(97)
        .map(|at| u32::try_from(at).unwrap())
        .collect();
    for pair in ends.windows(9) {
        let range = TextRange::new(pair[0], pair[8]);
        let found = format(&tree, Some(range), SPACES).unwrap();
        assert!(
            found.iter().all(|edit| range.contains_range(edit.range)),
            "{range:?}"
        );
        let output = apply(&source, &found);
        assert_eq!(comments(&output), comments(&source), "{range:?}");
        assert_eq!(formatted(&output), formatted(&source), "{range:?}");
    }
}

fn words(source: &str) -> Vec<&str> {
    let tokens = lex(source, &Section::whole(source)).tokens;
    let tokens = tokens.iter().filter(|token| token.kind != Kind::Eof);
    tokens.map(|token| token.range.of(source)).collect()
}

/// 字句の間のすべてにコメントを入れたもの。`before` は、コメントのすぐ前。
fn commented(words: &[&str], before: &str) -> String {
    let words = words.iter().enumerate();
    let words = words.map(|(at, word)| format!("{word}{before}# {at}\n"));
    format!("# 初め\n{}", words.collect::<String>())
}

/// 字句の並びが、書き方によらず同じ結果になる。コメントは 1 つも失われない。
#[test]
fn every_way_of_writing_ends_in_the_same_layout() {
    let words = words(SINK);
    let plain = formatted(&words.join(" "));
    assert_eq!(formatted(&words.join("\n")), plain);
    let windows = words.join("\n").replace('\n', "\r\n");
    assert_eq!(formatted(&windows), plain.replace('\n', "\r\n"));
    assert_eq!(formatted(&words.join(" , ")), plain);
    let sink = formatted(SINK);
    assert_eq!(comments(&sink), comments(SINK));
    for before in [" ", "\n", "\n\n  "] {
        let source = commented(&words, before);
        let output = formatted(&source);
        assert_eq!(comments(&output), comments(&source));
    }
    // 1 つずつ入れて、どの場所でも同じことを確かめる。
    for at in 0..words.len() {
        for comment in [" # c\n", "\n# c\n"] {
            let source = format!(
                "{}{comment}{}",
                words[..=at].join(" "),
                words[at + 1..].join(" ")
            );
            let output = formatted(&source);
            assert_eq!(comments(&output), ["# c"], "{at}");
        }
    }
}

#[test]
fn edits_are_answered_with_the_options_of_the_client() {
    let source = "# あ\ntype A{あ:Int}\ntype B{a:Int}\n".replace("あ:", "\"あ\" a:");
    let root = project("formatting", &[("a.graphql", &source)]);
    let path = root.join("a.graphql");
    let mut client = Client::open(&root, &json!({}));
    client.did_open(&path, &source);
    let asked = |size: u32, spaces: bool| {
        json!({
            "textDocument": {"uri": uri(&path)},
            "options": {"tabSize": size, "insertSpaces": spaces},
        })
    };
    let applied = |edits: &Value| {
        let lines: Vec<&str> = source.split_inclusive('\n').collect();
        let offset = |at: &Value| {
            let line = usize::try_from(at["line"].as_u64().unwrap()).unwrap();
            let column = usize::try_from(at["character"].as_u64().unwrap()).unwrap();
            let before: usize = lines[..line].iter().map(|line| line.len()).sum();
            // 「あ」は、UTF-16 でも 1 文字。
            let inner = lines.get(line).map_or(0, |line| {
                line.chars().take(column).map(char::len_utf8).sum()
            });
            u32::try_from(before + inner).unwrap()
        };
        let edits = edits.as_array().unwrap().iter().map(|edit| Edit {
            range: TextRange::new(
                offset(&edit["range"]["start"]),
                offset(&edit["range"]["end"]),
            ),
            text: edit["newText"].as_str().unwrap().to_owned(),
        });
        apply(&source, &edits.collect::<Vec<_>>())
    };
    let whole = client.request("textDocument/formatting", &asked(4, true));
    let expected = "# あ\ntype A {\n    \"あ\"\n    a: Int\n}\ntype B {\n    a: Int\n}\n";
    assert_eq!(applied(&whole), expected);
    let whole = client.request("textDocument/formatting", &asked(4, false));
    assert_eq!(applied(&whole), expected.replace("    ", "\t"));

    let mut params = asked(2, true);
    params["range"] = json!({
        "start": {"line": 2, "character": 0}, "end": {"line": 2, "character": 13},
    });
    let part = client.request("textDocument/rangeFormatting", &params);
    let expected = source.replace("type B{a:Int}", "type B {\n  a: Int\n}");
    assert_eq!(applied(&part), expected);

    // 誤りのある文書は整形しない。
    client.did_change(&path, &json!([{"text": "type A {"}]));
    let whole = client.request("textDocument/formatting", &asked(2, true));
    assert_eq!(whole, Value::Null);
}
