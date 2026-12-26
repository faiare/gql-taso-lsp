//! 構文の誤りの文。

use super::{Diagnostic, Severity};
use crate::locale::{Locale, localized};
use crate::syntax::{ErrorKind, Expected, SyntaxError, Tree};

pub fn diagnose(tree: &Tree, locale: Locale) -> Vec<Diagnostic> {
    let errors = tree.errors.iter();
    errors
        .map(|error| Diagnostic {
            range: error.range,
            severity: Severity::Error,
            code: "syntax",
            message: message(tree, error, locale),
        })
        .collect()
}

fn message(tree: &Tree, error: &SyntaxError, locale: Locale) -> String {
    let found = error.range.of(&tree.source);
    match error.kind {
        ErrorKind::UnexpectedCharacter => {
            let found = found.escape_debug();
            localized!(
                locale,
                "Unexpected character `{found}`",
                "使えない文字 `{found}`"
            )
        }
        ErrorKind::InvalidNumber => {
            localized!(
                locale,
                "Invalid number `{found}`",
                "数の書き方が正しくない: `{found}`"
            )
        }
        ErrorKind::InvalidEscape => localized!(
            locale,
            "Invalid escape sequence `{found}`",
            "エスケープの書き方が正しくない: `{found}`"
        ),
        ErrorKind::UnterminatedString => {
            localized!(locale, "Unterminated string", "文字列が閉じていない")
        }
        ErrorKind::Unclosed(open) => {
            localized!(locale, "Unclosed `{open}`", "`{open}` が閉じていない")
        }
        ErrorKind::VariableInConstant => localized!(
            locale,
            "Variables cannot be used here",
            "ここには変数を書けない"
        ),
        ErrorKind::DescriptionOnExtension => localized!(
            locale,
            "Extensions cannot have a description",
            "extend には説明を付けられない"
        ),
        ErrorKind::EmptyExtension => {
            localized!(
                locale,
                "The extension adds nothing",
                "extend が何も足していない"
            )
        }
        ErrorKind::TooDeep => localized!(locale, "Nested too deeply", "入れ子が深すぎる"),
        ErrorKind::Expected(expected) => {
            let expected = described(expected, locale);
            if found.is_empty() {
                return localized!(
                    locale,
                    "Expected {expected}, found the end",
                    "{expected}が要るが、ここで終わっている"
                );
            }
            // 説明の文字列などは長い。
            let line = found.lines().next().unwrap_or_default();
            let mut found: String = line.chars().take(20).collect();
            if found.len() < line.len() {
                found.push('…');
            }
            localized!(
                locale,
                "Expected {expected}, found `{found}`",
                "{expected}が要るが、`{found}` がある"
            )
        }
    }
}

fn described(expected: Expected, locale: Locale) -> String {
    match expected {
        Expected::Token(token) => localized!(locale, "`{token}`", "`{token}` "),
        Expected::Definition => localized!(locale, "a definition", "定義"),
        Expected::Name => localized!(locale, "a name", "名前"),
        Expected::Selection => localized!(locale, "a field", "フィールド"),
        Expected::Argument => localized!(locale, "an argument", "引数"),
        Expected::Value => localized!(locale, "a value", "値"),
        Expected::Type => localized!(locale, "a type", "型"),
        Expected::Field => localized!(locale, "a field definition", "フィールドの定義"),
        Expected::EnumValue => localized!(locale, "an enum value", "enum の値"),
        Expected::Variable => localized!(locale, "a variable", "変数"),
        Expected::OperationType => localized!(
            locale,
            "`query`, `mutation` or `subscription`",
            "`query`・`mutation`・`subscription` のどれか"
        ),
        Expected::DirectiveLocation => {
            localized!(locale, "a directive location", "ディレクティブの場所")
        }
        Expected::Extension => {
            localized!(locale, "a kind of type or `schema`", "型の種類か `schema` ")
        }
    }
}
