//! 誤りの直し方。
//!
//! 直し方は [`crate::diagnostics`] が誤りと一緒に見つける。ここでは、それを編集にする。

use std::sync::atomic::AtomicBool;

use crate::diagnostics::{Diagnostic, Inserted, Repair, Target, diagnose};
use crate::locale::{Locale, localized};
use crate::syntax::Tree;
use crate::syntax::ast::{Definition, Operation};
use crate::text::TextRange;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub range: TextRange,
    pub text: String,
}

/// 1 つの直し方。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub title: String,
    pub edit: Edit,
    /// 直す誤りの `code` と範囲。
    pub code: &'static str,
    pub fixes: TextRange,
    /// その誤りの、ただ 1 つの直し方か。
    pub is_only: bool,
}

/// `range` に触れる誤りの直し方。
#[must_use]
pub fn find(
    target: Target,
    range: TextRange,
    locale: Locale,
    cancelled: &AtomicBool,
) -> Vec<Action> {
    let found = diagnose(target, locale, cancelled).into_iter();
    let found = found.filter(|one| one.range.start <= range.end && range.start <= one.range.end);
    found
        .flat_map(|diagnostic| actions(target.tree, diagnostic, locale))
        .filter(|action| fits(target.tree, &action.edit))
        .collect()
}

/// 1 つの文書の中だけを、囲みを壊さずに変えるか。
fn fits(tree: &Tree, edit: &Edit) -> bool {
    let mut sections = tree.sections.iter();
    let Some(section) = sections.find(|section| section.owns(edit.range)) else {
        return false;
    };
    let mut holes = section.holes.iter();
    if holes.any(|hole| edit.range.contains_range(*hole)) {
        return false;
    }
    // TypeScript などの文字列を終わらせるか、別の意味になる文字。
    let special: &[char] = if section.is_template {
        &['`', '\\']
    } else {
        &['"', '\'', '\\', '\n']
    };
    // `$` は、変数の名前にも使う。
    !tree.is_embedded() || !(edit.text.contains(special) || edit.text.contains("${"))
}

fn actions(tree: &Tree, diagnostic: Diagnostic, locale: Locale) -> Vec<Action> {
    let Some(repair) = diagnostic.repair else {
        return Vec::new();
    };
    let edits: Vec<(String, Edit)> = match repair {
        Repair::Replace(names) => {
            let edits = names.into_iter().map(|name| {
                let title = localized!(locale, "Change to `{name}`", "`{name}` に置き換える");
                let edit = Edit {
                    range: diagnostic.range,
                    text: name,
                };
                (title, edit)
            });
            edits.collect()
        }
        Repair::Insert { at, text, what } => {
            let edit = Edit {
                range: TextRange::new(at, at),
                text,
            };
            vec![(inserting(&what, locale), edit)]
        }
        Repair::RemoveVariable(name) => {
            let title = localized!(locale, "Remove `${name}`", "変数 `${name}` を除く");
            let range = variable(tree, diagnostic.range);
            let edit = range.map(|range| Edit {
                range,
                text: String::new(),
            });
            edit.map(|edit| (title, edit)).into_iter().collect()
        }
    };
    let is_only = edits.len() == 1;
    let edits = edits.into_iter().map(|(title, edit)| Action {
        title,
        edit,
        code: diagnostic.code,
        fixes: diagnostic.range,
        is_only,
    });
    edits.collect()
}

fn inserting(what: &Inserted, locale: Locale) -> String {
    let list = |names: &[String]| {
        let names: Vec<_> = names.iter().map(|name| format!("`{name}`")).collect();
        names.join(&localized!(locale, ", ", "・"))
    };
    match what {
        Inserted::Arguments(names) => {
            let names = list(names);
            localized!(locale, "Add {names}", "{names} を足す")
        }
        Inserted::Selection => localized!(locale, "Add a selection", "`{{ }}` で選択を足す"),
        Inserted::Fields(names) => {
            let names = list(names);
            localized!(
                locale,
                "Add the missing fields {names}",
                "足りないフィールド {names} を足す"
            )
        }
        Inserted::NonNull => localized!(
            locale,
            "Make the variable non-null",
            "変数の型に `!` を付ける"
        ),
    }
}

/// `name` に書かれた変数の宣言の、除く範囲。隣との区切りも含める。
fn variable(tree: &Tree, name: TextRange) -> Option<TextRange> {
    let mut operations = tree
        .document
        .definitions
        .iter()
        .filter_map(|one| match one {
            Definition::Operation(node) => Some(node),
            _ => None,
        });
    let (node, at): (&Operation, usize) = operations.find_map(|node| {
        let mut variables = node.variables.iter();
        let at = variables.position(|variable| variable.variable.range == name)?;
        Some((node, at))
    })?;
    let source = &*tree.source;
    let own = node.variables[at].range;
    if let Some(next) = node.variables.get(at + 1) {
        return Some(TextRange::new(own.start, next.range.start));
    }
    if let Some(before) = at.checked_sub(1).map(|at| node.variables[at].range) {
        return Some(TextRange::new(before.end, own.end));
    }
    // 空の `( )` は書けないので、括弧ごと除く。間にコメントがあれば、何もしない。
    let is_gap =
        |character: char| character.is_whitespace() || matches!(character, ',' | '\u{feff}');
    let before = source[..own.start as usize].trim_end_matches(is_gap);
    let after = source[own.end as usize..].trim_start_matches(is_gap);
    if !before.ends_with('(') || !after.starts_with(')') {
        return None;
    }
    let start = u32::try_from(before.len()).ok()? - 1;
    let end = u32::try_from(source.len() - after.len()).ok()? + 1;
    Some(TextRange::new(start, end))
}
