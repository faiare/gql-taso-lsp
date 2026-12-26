//! 公式の実装 graphql-js の検証のテストの例で、誤りの有無と場所を確かめる。
//!
//! 例は `cases.txt`。より多くの例での突き合わせは `tools/oracle/rules.mjs`。

use std::collections::BTreeSet;
use std::sync::atomic::AtomicBool;

use gql_taso_lsp::diagnostics::{Target, diagnose};
use gql_taso_lsp::locale::Locale;
use gql_taso_lsp::sources::Sources as _;

#[path = "../support/mod.rs"]
mod support;

struct Case<'a> {
    rule: &'a str,
    name: &'a str,
    /// 別のファイルに書くスキーマ。
    schema: Option<String>,
    text: String,
    /// 誤りごとの、関連する行。
    errors: Vec<Vec<usize>>,
}

fn cases() -> Vec<Case<'static>> {
    let source = include_str!("cases.txt");
    let mut parts = source.split("\n=== ").skip(1);
    let shared = parts.next().unwrap().strip_prefix("schema\n").unwrap();
    // 前に書かれたスキーマ。
    let mut last = String::new();
    let cases = parts.map(|part| {
        let mut sections = part.split("\n--- ");
        let (rule, name) = sections.next().unwrap().split_once(" / ").unwrap();
        let mut case = Case {
            rule,
            name,
            schema: Some(shared.to_owned()),
            text: String::new(),
            errors: Vec::new(),
        };
        for section in sections {
            let (kind, body) = section.split_once('\n').unwrap_or((section, ""));
            match kind {
                "sdl" if body.trim().is_empty() => case.schema = None,
                "schema" | "sdl" => {
                    body.clone_into(&mut last);
                    case.schema = Some(last.clone());
                }
                "same schema" | "same sdl" => case.schema = Some(last.clone()),
                "text" => body.clone_into(&mut case.text),
                "errors" => {
                    let errors = body.split_whitespace();
                    let lines =
                        |error: &str| error.split('+').map(|n| n.parse().unwrap()).collect();
                    case.errors = errors.map(lines).collect();
                }
                _ => panic!("{kind}"),
            }
        }
        case
    });
    cases.collect()
}

/// 規則に当たる `code`。
fn codes(rule: &str) -> &'static [&'static str] {
    match rule {
        "FieldsOnCorrectTypeRule" => &["unknown-field"],
        "FragmentsOnCompositeTypesRule" => &["invalid-fragment-type"],
        "KnownArgumentNamesOnDirectivesRule" | "KnownArgumentNamesRule" => &["unknown-argument"],
        "KnownDirectivesRule" => &["unknown-directive", "misplaced-directive"],
        "KnownFragmentNamesRule" => &["unknown-fragment"],
        "KnownOperationTypesRule" => &["unsupported-operation"],
        "KnownTypeNamesRule" => &["unknown-type"],
        "LoneAnonymousOperationRule" => &["lone-anonymous-operation"],
        "LoneSchemaDefinitionRule" => &["duplicate-schema"],
        "NoDeprecatedCustomRule" => &["deprecated"],
        "NoFragmentCyclesRule" => &["fragment-cycle"],
        "NoUndefinedVariablesRule" => &["undefined-variable"],
        "NoUnusedFragmentsRule" => &["unused-fragment"],
        "NoUnusedVariablesRule" => &["unused-variable"],
        "OverlappingFieldsCanBeMergedRule" => &["conflicting-fields"],
        "PossibleFragmentSpreadsRule" => &["impossible-fragment"],
        "PossibleTypeExtensionsRule" => &["unknown-type", "mismatched-extension"],
        "ProvidedRequiredArgumentsOnDirectivesRule" | "ProvidedRequiredArgumentsRule" => {
            &["missing-argument"]
        }
        "ScalarLeafsRule" => &["missing-selection", "unexpected-selection"],
        "SingleFieldSubscriptionsRule" => &["subscription-root"],
        "UniqueArgumentDefinitionNamesRule" | "UniqueArgumentNamesRule" => &["duplicate-argument"],
        "UniqueDirectiveNamesRule" => &["duplicate-directive"],
        "UniqueDirectivesPerLocationRule" => &["repeated-directive"],
        "UniqueEnumValueNamesRule" => &["duplicate-enum-value"],
        "UniqueFieldDefinitionNamesRule" => &["duplicate-field"],
        "UniqueFragmentNamesRule" => &["duplicate-fragment"],
        "UniqueInputFieldNamesRule" => &["duplicate-input-field"],
        "UniqueOperationNamesRule" => &["duplicate-operation"],
        "UniqueOperationTypesRule" => &["duplicate-root"],
        "UniqueTypeNamesRule" => &["duplicate-type"],
        "UniqueVariableNamesRule" => &["duplicate-variable"],
        "ValuesOfCorrectTypeRule" => &[
            "invalid-value",
            "unknown-enum-value",
            "unknown-input-field",
            "missing-input-field",
            "one-of",
        ],
        "VariablesAreInputTypesRule" => &["invalid-variable-type"],
        "VariablesInAllowedPositionRule" => &["mismatched-variable"],
        _ => panic!("{rule}"),
    }
}

/// わざと違う答えにしたもの。例の名前の終わりと、理由。
const INTENDED: [(&str, &str); 16] = [
    (
        "contains unknown fragments with ref cycle",
        "互いに広げ合うものは、使われているとみなす。輪の誤りは出る",
    ),
    ("redefine schema in schema extension", OTHER_FILE),
    ("redefine implicit schema in schema extension", OTHER_FILE),
    (
        "adding conflicting operation types to existing schema",
        OTHER_FILE,
    ),
    (
        "adding conflicting operation types to existing schema twice",
        OTHER_FILE,
    ),
    (
        "adding conflicting fields to existing schema twice",
        OTHER_FILE,
    ),
    (
        "adding conflicting value to existing schema twice",
        OTHER_FILE,
    ),
    (
        "adding new directive with standard name to existing schema",
        OTHER_FILE,
    ),
    (
        "adding conflicting directives to existing schema",
        OTHER_FILE,
    ),
    ("adding conflicting types to existing schema", OTHER_FILE),
    ("with unknown directive in schema extension", UNDECLARED),
    ("extending unknown type", UNDECLARED),
    ("does not consider non-type definitions", UNDECLARED),
    ("extending unknown types within existing schema", UNDECLARED),
    (
        "duplicate directives between SDL definitions and extensions",
        "重複した定義は、別のものとみなす",
    ),
    (
        "finds invalid cases even with field named after fragment",
        UNKNOWN,
    ),
];
const OTHER_FILE: &str = "ほかのファイルとの重複は、スキーマの写しかもしれない";
const UNDECLARED: &str = "宣言のないディレクティブがあれば、フレームワークが宣言を足すかもしれない";
const UNKNOWN: &str = "見つからない型が、ほかの型と重なるかは分からない";
/// 上と同じ理由の、名前の始まりで見分けるもの。
const UNKNOWN_PARENTS: [&str; 2] = [
    "reports each conflict once",
    "reports deep conflict after nested",
];

#[test]
fn the_examples_of_the_reference_implementation_agree() {
    let mut different = Vec::new();
    let mut intended = BTreeSet::new();
    let cases = cases();
    assert!(cases.len() > 450, "{}", cases.len());
    for case in &cases {
        let mut files = vec![("a.graphql", &*case.text)];
        files.extend(case.schema.as_deref().map(|text| ("schema.graphql", text)));
        let index = support::index(&files);
        let sources = support::Files::new(&files);
        let path = support::path("a.graphql");
        let tree = sources.tree(&path).unwrap();
        assert!(tree.errors.is_empty(), "{}: {:?}", case.name, tree.errors);
        let target = Target {
            path: &path,
            tree: &tree,
            index: &index,
            sources: &sources,
        };
        let found = diagnose(target, Locale::English, &AtomicBool::new(false));
        let found = found
            .iter()
            .filter(|one| codes(case.rule).contains(&one.code));
        let line = |offset: u32| case.text[..offset as usize].matches('\n').count() + 1;
        let ours: BTreeSet<usize> = found.map(|one| line(one.range.start)).collect();
        // 誤りごとに、関連する行のどれかに出ていればよい。
        let mut errors = case.errors.iter();
        let is_found = errors.all(|lines| lines.iter().any(|line| ours.contains(line)));
        let mut lines = ours.iter();
        let is_right = lines.all(|line| case.errors.iter().flatten().any(|own| own == line));
        if is_found && is_right {
            continue;
        }
        let known = INTENDED.iter().find(|(name, _)| case.name.ends_with(name));
        if let Some((name, _)) = known {
            intended.insert(*name);
        } else if !UNKNOWN_PARENTS.iter().any(|name| case.name.contains(name)) {
            let (rule, name, errors) = (case.rule, case.name, &case.errors);
            different.push(format!("{rule} / {name}: {errors:?} でなく {ours:?}"));
        }
    }
    assert!(different.is_empty(), "{}", different.join("\n"));
    let unused = INTENDED.iter().filter(|(name, _)| !intended.contains(name));
    assert_eq!(unused.count(), 0, "もう違わないものが残っている");
}

/// 節の規則に当たる `code`。
fn codes_of_section(section: &str) -> &'static [&'static str] {
    match section {
        // 型の定義とクエリを 1 つの文書に書けないのは、実行するときの決まり。
        "Executable Definitions" => &["unknown-field"],
        "Operation Type Existence" => &["unsupported-operation"],
        "Operation Name Uniqueness" => &["duplicate-operation"],
        "Lone Anonymous Operation" => &["lone-anonymous-operation"],
        "Single Root Field" => &["subscription-root"],
        "Field Selections" => &["unknown-field"],
        "Field Selection Merging" => &["conflicting-fields"],
        "Leaf Field Selections" => &["missing-selection", "unexpected-selection"],
        "Argument Names" => &["unknown-argument"],
        "Required Arguments" => &["missing-argument", "invalid-value"],
        "Fragment Name Uniqueness" => &["duplicate-fragment"],
        "Fragment Spread Type Existence" => &["unknown-type"],
        "Fragments on Object, Interface or Union Types" => &["invalid-fragment-type"],
        "Fragments Must Be Used" => &["unused-fragment"],
        "Fragment Spread Target Defined" => &["unknown-fragment"],
        "Fragment Spreads Must Not Form Cycles" => &["fragment-cycle"],
        "Object Spreads in Object Scope"
        | "Abstract Spreads in Object Scope"
        | "Object Spreads in Abstract Scope"
        | "Abstract Spreads in Abstract Scope" => &["impossible-fragment"],
        "Values of Correct Type" => &["invalid-value", "one-of", "mismatched-variable"],
        "Input Object Field Names" => &["unknown-input-field"],
        "Input Object Field Uniqueness" => &["duplicate-input-field"],
        "Directives Are in Valid Locations" => &["misplaced-directive"],
        "Directives Are Unique per Location" => &["repeated-directive"],
        "Variable Uniqueness" => &["duplicate-variable"],
        "Variables Are Input Types" => &["invalid-variable-type"],
        "All Variable Uses Defined" => &["undefined-variable"],
        "All Variables Used" => &["unused-variable"],
        "All Variable Usages Are Allowed" => &["mismatched-variable"],
        _ => panic!("{section}"),
    }
}

/// 仕様の 5 章の例が、正しいか誤りか。例は、節の規則だけを見せる断片なので、使われないフラグメントなど、
/// ほかの規則の誤りはあってよい。
#[test]
fn the_examples_of_the_specification_agree() {
    // 仕様に書かれていない、例の使う型。
    let mut shared = String::from(
        "type Subscription { newMessage: Message disallowedSecondRootField: Boolean }
type Message { body: String sender: String }
",
    );
    let mut own: Option<(&str, &str)> = None;
    let mut different = Vec::new();
    let mut count = 0;
    let source = include_str!("spec.txt");
    for part in source.split("\n=== ").skip(1) {
        let (title, text) = part.split_once('\n').unwrap();
        let (kind, section) = title.split_once(" / ").unwrap();
        let (section, lines) = section.split_once(": ").unwrap_or((section, ""));
        count += 1;
        match kind {
            "schema" => {
                shared += text;
                continue;
            }
            "own schema" => {
                own = Some((section, text));
                continue;
            }
            _ => assert!(matches!(kind, "valid" | "invalid" | "allowed"), "{kind}"),
        }
        let own = own.filter(|(only, _)| *only == section);
        let schema = own.map_or(&*shared, |(_, schema)| schema);
        let files = [("a.graphql", text), ("schema.graphql", schema)];
        let index = support::index(&files);
        let sources = support::Files::new(&files);
        let path = support::path("a.graphql");
        let tree = sources.tree(&path).unwrap();
        assert!(tree.errors.is_empty(), "{title}: {:?}", tree.errors);
        let target = Target {
            path: &path,
            tree: &tree,
            index: &index,
            sources: &sources,
        };
        let found = diagnose(target, Locale::English, &AtomicBool::new(false));
        let line = |offset: u32| text[..offset as usize].matches('\n').count() + 1;
        let codes = codes_of_section(section);
        let found = found.iter().filter(|one| codes.contains(&one.code));
        let ours: BTreeSet<usize> = found.map(|one| line(one.range.start)).collect();
        let expected = lines.split_whitespace().map(|line| line.parse().unwrap());
        if ours != expected.collect() || ours.is_empty() == (kind == "invalid") {
            different.push(format!("{title}: {ours:?}\n{text}"));
        }
    }
    assert_eq!(count, 96);
    assert!(different.is_empty(), "{}", different.join("\n"));
}
