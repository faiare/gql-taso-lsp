//! 確かに誤りと言える所。
//!
//! 分からないもの（宣言が揃っていないかもしれないものなど）は、誤りにしない。

mod syntax;

use crate::locale::Locale;
use crate::syntax::Tree;
use crate::text::TextRange;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    /// 誤りでなく、直すとよい所。
    Hint,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub range: TextRange,
    pub severity: Severity,
    /// 規則の名前。変えると、利用者の設定が効かなくなる。
    pub code: &'static str,
    pub message: String,
}

/// `tree` の誤り。位置の順。
#[must_use]
pub fn diagnose(tree: &Tree, locale: Locale) -> Vec<Diagnostic> {
    let mut found = syntax::diagnose(tree, locale);
    found.sort_by_key(|diagnostic| (diagnostic.range.start, diagnostic.range.end));
    found
}
