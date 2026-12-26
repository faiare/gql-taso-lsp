//! 作業フォルダーの全体からの、名前による宣言の検索。索引の要約だけを読む。

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::Kind;
use crate::declarations::{Place, declared as places};
use crate::index::{FileSummary, Index, is_introspection};
use crate::resolve::Symbol;
use crate::syntax::ast::TypeKind;
use crate::text::TextRange;

/// 答える数の上限。
const LIMIT: usize = 200;

/// 見つけた宣言。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Declared<'a> {
    pub name: &'a str,
    pub kind: Kind,
    /// フィールドと enum の値では、型の名前。
    pub container: Option<&'a str>,
    pub path: &'a Arc<Path>,
    /// 名前の書かれた範囲。
    pub range: TextRange,
    pub is_deprecated: bool,
}

/// 大文字と小文字を区別せずに、`query` を含む名前の宣言。よく合うものから並べる。`@` で始まる `query` では、
/// ディレクティブだけを探す。取り消したら `None`。
#[must_use]
pub fn search<'a>(
    index: &'a Index,
    query: &str,
    cancelled: &AtomicBool,
) -> Option<Vec<Declared<'a>>> {
    let (query, only_directives) = match query.strip_prefix('@') {
        Some(name) => (name, true),
        None => (query, false),
    };
    let mut found = Vec::new();
    for (path, file) in index.files() {
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }
        each(index, path, file, &mut |declared| {
            let is_wanted = !only_directives || declared.kind == Kind::Directive;
            if is_wanted
                && contains(declared.name, query)
                && (!is_introspection(path) || is_shown(index, &declared))
            {
                found.push((closeness(declared.name, query), declared));
            }
        });
    }
    if found.len() > LIMIT {
        found.select_nth_unstable(LIMIT);
        found.truncate(LIMIT);
    }
    found.sort_unstable();
    Some(found.into_iter().map(|(_, declared)| declared).collect())
}

/// introspection の JSON の宣言 `declared` を見せるか。
///
/// 同じものの SDL があれば、そちらだけを見せる。設定が使わない JSON も見せない。
fn is_shown(index: &Index, declared: &Declared) -> bool {
    let schema = index.schema(declared.path);
    let (name, owner) = (declared.name, declared.container);
    let is_input = || {
        let entry = owner.and_then(|owner| schema.ty(owner));
        entry.is_some_and(|entry| entry.kind() == TypeKind::Input)
    };
    let symbol = match declared.kind {
        Kind::Directive => Symbol::Directive(name),
        Kind::EnumValue => Symbol::EnumValue { owner, name },
        Kind::Field if is_input() => Symbol::InputField { owner, name },
        Kind::Field => Symbol::Field { owner, name },
        _ => Symbol::Type(name),
    };
    places(symbol, schema).contains(&Place {
        path: declared.path.clone(),
        range: declared.range,
    })
}

fn contains(name: &str, query: &str) -> bool {
    let mut parts = name.as_bytes().windows(query.len().max(1));
    query.is_empty() || parts.any(|part| part.eq_ignore_ascii_case(query.as_bytes()))
}

/// 並べる順。`query` で始まるもの、大文字と小文字も合うもの、短いものを先にする。
fn closeness(name: &str, query: &str) -> (bool, bool, usize) {
    let start = name.as_bytes().get(..query.len());
    let starts = start.is_some_and(|start| start.eq_ignore_ascii_case(query.as_bytes()));
    (!starts, !name.contains(query), name.len())
}

/// `file` の宣言。`extend` の後の型は、定義がどこにもないときだけ含む。
fn each<'a>(
    index: &'a Index,
    path: &'a Arc<Path>,
    file: &'a FileSummary,
    found: &mut dyn FnMut(Declared<'a>),
) {
    let mut add = |name, range, kind, container, is_deprecated| {
        found(Declared {
            name,
            kind,
            container,
            path,
            range,
            is_deprecated,
        });
    };
    for ty in &file.types {
        let entry = index.schema(path).ty(&ty.name);
        let has_definition = entry.is_some_and(|entry| entry.definitions().next().is_some());
        if !ty.is_extension || !has_definition {
            add(&*ty.name, ty.name_range, ty.kind.into(), None, false);
        }
        let container = Some(&*ty.name);
        for field in &ty.fields {
            let is_deprecated = field.deprecated.is_some();
            add(
                &field.name,
                field.name_range,
                Kind::Field,
                container,
                is_deprecated,
            );
        }
        for input in &ty.inputs {
            let is_deprecated = input.deprecated.is_some();
            add(
                &input.name,
                input.name_range,
                Kind::Field,
                container,
                is_deprecated,
            );
        }
        for value in &ty.values {
            let is_deprecated = value.deprecated.is_some();
            add(
                &value.name,
                value.name_range,
                Kind::EnumValue,
                container,
                is_deprecated,
            );
        }
    }
    for directive in &file.directives {
        let is_deprecated = directive.deprecated.is_some();
        add(
            &directive.name,
            directive.name_range,
            Kind::Directive,
            None,
            is_deprecated,
        );
    }
    for operation in &file.operations {
        if let Some(name) = &operation.name {
            add(&name.name, name.range, Kind::Operation, None, false);
        }
    }
    for fragment in &file.fragments {
        add(
            &fragment.name,
            fragment.name_range,
            Kind::Fragment,
            None,
            false,
        );
    }
}
