//! 確かに誤りと言える所。
//!
//! 分からないもの（宣言が揃っていないかもしれないものなど）は、誤りにしない。同じ名前の宣言が重なって
//! いれば、どの宣言とも合わないときだけ誤りとする。
//!
//! 構文の誤りのある定義は、読み違えているかもしれないので、構文のほかは調べない。

mod arguments;
mod checker;
mod cycles;
mod definitions;
mod deprecated;
mod directives;
mod fragments;
mod graph;
mod implementations;
mod merging;
mod names;
mod operations;
mod selections;
mod subscriptions;
mod syntax;
mod typed;
mod types;
mod values;
mod variables;

pub(crate) use merging::Renaming;

use std::collections::BTreeSet;
use std::iter;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::declarations::{Place, type_definitions};
use crate::index::{Index, View};
use crate::locale::Locale;
use crate::similar::Similar;
use crate::sources::Sources;
use crate::syntax::Tree;
use crate::text::TextRange;
use checker::{Checker, Library};
use typed::Site;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    /// 誤りでなく、直すとよい所。
    Hint,
}

/// 見せ方を変える印。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tag {
    Deprecated,
    Unnecessary,
}

/// 重複の相手など、関連する場所。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Related {
    pub place: Place,
    pub message: String,
}

/// 確かな直し方。編集の形にするのは [`crate::actions`]。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Repair {
    /// 診断の範囲を、どれかに置き換える。近い順。
    Replace(Vec<String>),
    /// 位置 `at` に `text` を書き足す。
    Insert {
        at: u32,
        text: String,
        what: Inserted,
    },
    /// 使わない変数の宣言を除く。
    RemoveVariable(String),
}

/// 書き足すもの。直し方の題に使う。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Inserted {
    /// 必須の引数か input のフィールドの名前。
    Arguments(Vec<String>),
    Selection,
    /// インターフェースの、足りないフィールドの名前。
    Fields(Vec<String>),
    NonNull,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub range: TextRange,
    pub severity: Severity,
    /// 規則の名前。変えると、利用者の設定が効かなくなる。
    pub code: &'static str,
    pub message: String,
    pub tag: Option<Tag>,
    pub related: Vec<Related>,
    pub repair: Option<Repair>,
}

impl Diagnostic {
    fn new(severity: Severity, range: TextRange, code: &'static str, message: String) -> Self {
        Self {
            range,
            severity,
            code,
            message,
            tag: None,
            related: Vec::new(),
            repair: None,
        }
    }

    fn error(range: TextRange, code: &'static str, message: String) -> Self {
        Self::new(Severity::Error, range, code, message)
    }

    fn hint(range: TextRange, code: &'static str, message: String, tag: Tag) -> Self {
        Self {
            tag: Some(tag),
            ..Self::new(Severity::Hint, range, code, message)
        }
    }

    fn related(mut self, place: Place, message: String) -> Self {
        self.related.push(Related { place, message });
        self
    }

    fn repaired(mut self, repair: Option<Repair>) -> Self {
        self.repair = repair;
        self
    }
}

/// 1 つのファイルで知らせる数の上限。壊れた大きなファイルで、メモリを使い尽くさない。
///
/// VS Code も、1 つのファイルではこの数までしか見せない。
pub const MAX_FOUND: usize = 1000;

/// 調べるファイル。
#[derive(Clone, Copy)]
pub struct Target<'a> {
    pub path: &'a Path,
    pub tree: &'a Tree,
    /// `tree` の宣言も入っている。
    pub index: &'a Index,
    /// 使っているフラグメントの書かれた、ほかのファイルを読む。
    pub sources: &'a dyn Sources,
}

/// `target` の誤り。位置の順。`cancelled` が立ったら、見つけた所までで返す。
#[must_use]
pub fn diagnose(target: Target, locale: Locale, cancelled: &AtomicBool) -> Vec<Diagnostic> {
    // クエリの側と、宣言の側。
    let (mut uses, mut declarations) = (None, None);
    let views = target.index.schemas(target.path);
    let declares = views.iter().any(|view| view.declares);
    let similar = Similar::default();
    let is_cleared = |found: &Option<Vec<Diagnostic>>| found.as_ref().is_some_and(Vec::is_empty);
    for view in views {
        let found = diagnose_in(target, view, &similar, locale, cancelled).into_iter();
        let (inside, outside) = found.partition(|one| is_in_declaration(target.tree, one));
        keep_common(&mut uses, outside);
        // 宣言が入っていないスキーマでは、宣言を調べていない。
        if view.declares {
            keep_common(&mut declarations, inside);
        }
        // 残っているものがなければ、ほかのスキーマで見ても増えない。
        let is_done = is_cleared(&uses) && (!declares || is_cleared(&declarations));
        if is_done || cancelled.load(Ordering::Relaxed) {
            break;
        }
    }
    let mut found = syntax::diagnose(target.tree, locale);
    found.extend(uses.unwrap_or_default());
    found.extend(declarations.unwrap_or_default());
    found.sort_by_key(|one| (one.range.start, one.range.end));
    found.truncate(MAX_FOUND);
    found
}

/// いくつかのプロジェクトに共通のファイルでは、どのスキーマでも誤りのものだけを残す。
fn keep_common(known: &mut Option<Vec<Diagnostic>>, found: Vec<Diagnostic>) {
    let Some(known) = known else {
        *known = Some(found);
        return;
    };
    known.retain_mut(|one| {
        let mut same = found.iter();
        let same = same.find(|other| other.range == one.range && other.code == one.code);
        // 直し方も、どのスキーマでも同じものだけ。
        if same.is_some_and(|same| same.repair != one.repair) {
            one.repair = None;
        }
        same.is_some()
    });
}

/// 型などの宣言の中の誤りか。
fn is_in_declaration(tree: &Tree, found: &Diagnostic) -> bool {
    type_definitions(tree).any(|definition| definition.contains_range(found.range))
}

/// 名前を変えると、`target` で新しくぶつかる、結果の同じ所のフィールド。
///
/// 読まなかったファイルと、最後まで調べられなかったファイルは、ぶつかるか分からないので、`unread` に足す。
pub(crate) fn clash(
    target: Target,
    renaming: Renaming,
    unread: &Mutex<BTreeSet<Arc<Path>>>,
    cancelled: &AtomicBool,
) -> Option<Place> {
    let is_renamed = |place: &Place| {
        let mut ranges = renaming.places.get(&*place.path).into_iter().flatten();
        ranges.any(|range| place.range.contains_range(*range))
    };
    let similar = Similar::default();
    let mut views = target.index.schemas(target.path).into_iter();
    views.find_map(|view| {
        let library = Library::load(target, view.schema);
        let add = |paths: &mut dyn Iterator<Item = Arc<Path>>| {
            let unread = unread.lock();
            unread.unwrap_or_else(PoisonError::into_inner).extend(paths);
        };
        add(&mut library.unread().cloned());
        let checker = Checker::new(
            target,
            view,
            &library,
            &similar,
            Locale::default(),
            cancelled,
        );
        merging::check(&checker);
        let known: Vec<TextRange> = checker.take().iter().map(|one| one.range).collect();
        if !merging::check_renamed(&checker, Some(renaming)) {
            add(&mut iter::once(target.path.into()));
        }
        let mut found = checker.take().into_iter();
        let new = found.find(|one| !known.contains(&one.range))?;
        // 変えない方を見せる。
        let related = new.related.into_iter().map(|related| related.place);
        let mut places = related.chain([checker.here(new.range)]);
        let first = places.next()?;
        Some(if is_renamed(&first) {
            places.next()?
        } else {
            first
        })
    })
}

/// `view` のスキーマで見た、構文のほかの誤り。
fn diagnose_in(
    target: Target,
    view: View,
    similar: &Similar,
    locale: Locale,
    cancelled: &AtomicBool,
) -> Vec<Diagnostic> {
    let library = Library::load(target, view.schema);
    let checker = Checker::new(target, view, &library, similar, locale, cancelled);
    let rules: [fn(&Checker); 13] = [
        names::check,
        deprecated::check,
        in_place,
        operations::check,
        subscriptions::check,
        fragments::check,
        variables::check,
        merging::check,
        values::check_defaults,
        definitions::check,
        types::check,
        implementations::check,
        cycles::check,
    ];
    for rule in rules {
        if checker.is_done() {
            break;
        }
        rule(&checker);
    }
    checker.finish()
}

/// 書かれた所の型だけで決まる規則。
fn in_place(checker: &Checker) {
    for definition in checker.sound() {
        if checker.is_done() {
            return;
        }
        typed::visit(
            checker.tree,
            checker.schema,
            definition,
            &mut |site| match &site {
                Site::Field(field) => {
                    arguments::check_field(checker, field);
                    selections::check(checker, field);
                }
                Site::Directives { nodes, location } => {
                    directives::check(checker, nodes, *location);
                }
                Site::Value(position) => values::check(checker, position),
                Site::Spread { node, owner } => fragments::check_spread(checker, node, *owner),
                Site::Inline { node, owner } => fragments::check_inline(checker, node, *owner),
            },
        );
    }
}
