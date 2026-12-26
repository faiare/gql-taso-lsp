//! 結果の中の名前。
//!
//! 1 つの選択と、その中のインラインフラグメントで選んだフィールドは、結果の同じ所に入る。

use crate::index::TypeRef;
use crate::syntax::Tree;
use crate::syntax::ast::{Definition, Field, Selection, SelectionSet};
use crate::text::TextRange;

/// 結果の形が同じか。どちらも、型と、選択のできない型かの組。仕様の「SameResponseShape」。
///
/// 複合型どうしなら、中の選択は別に比べる。
#[must_use]
pub fn has_same_shape(
    (one, is_leaf): (&TypeRef, bool),
    (other, is_other_leaf): (&TypeRef, bool),
) -> bool {
    one.wrappers == other.wrappers
        && is_leaf == is_other_leaf
        && (!is_leaf || one.name == other.name)
}

/// 結果の同じ所に入るフィールドの組のすべて。
fn groups(tree: &Tree) -> Vec<Vec<&Field>> {
    fn collect<'a>(
        set: Option<&'a SelectionSet>,
        group: &mut Vec<&'a Field>,
        all: &mut Vec<Vec<&'a Field>>,
    ) {
        for selection in set.iter().flat_map(|set| &set.selections) {
            match selection {
                Selection::Field(node) => {
                    group.push(node);
                    let mut inner = Vec::new();
                    collect(node.selection_set.as_ref(), &mut inner, all);
                    all.push(inner);
                }
                Selection::Inline(node) => collect(node.selection_set.as_ref(), group, all),
                Selection::Spread(_) => {}
            }
        }
    }
    let mut all = Vec::new();
    for definition in &tree.document.definitions {
        let set = match definition {
            Definition::Operation(node) => node.selection_set.as_ref(),
            Definition::Fragment(node) => node.selection_set.as_ref(),
            _ => None,
        };
        let mut group = Vec::new();
        collect(set, &mut group, &mut all);
        all.push(group);
    }
    all
}

/// `at` に書かれた別名と、結果の同じ所に入る同じ別名。
#[must_use]
pub fn same_aliases(tree: &Tree, at: TextRange) -> Vec<TextRange> {
    for group in groups(tree) {
        let aliases = group.iter().filter_map(|field| field.alias);
        let aliases: Vec<_> = aliases.collect();
        if let Some(asked) = aliases.iter().find(|alias| alias.range == at) {
            let name = tree.text(*asked);
            let same = aliases.iter().filter(|alias| tree.text(**alias) == name);
            return same.map(|alias| alias.range).collect();
        }
    }
    vec![at]
}
