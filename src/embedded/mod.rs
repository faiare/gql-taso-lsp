//! TypeScript などに埋め込んだ GraphQL の書かれた範囲。
//!
//! 見つけるのは、次の書き方。
//!
//! - タグ `` gql`…` ``・`` graphql`…` ``・`` gql.name`…` ``・`` apollo.gql`…` ``
//! - 呼び出し `` gql(`…`) ``・`` graphql(`…`) ``・`gql("…")`
//! - 印 `` /* GraphQL */ `…` `` と、`#graphql` で始まるテンプレート
//!
//! `+` でつないだ文字列は、文書の一部しか分からないので見つけない。`` octokit.graphql(`…`) `` のような、
//! ほかのものの呼び出しも、別のスキーマに送ることが多いので見つけない。

mod markup;
mod script;

use crate::text::TextRange;

/// GraphQL を埋め込める書き方。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Host {
    /// JSX のないもの。`<T>x` は型の変換。
    Script,
    ScriptWithJsx,
    /// `<script>` を持つ、Vue と Svelte。
    Component,
}

/// 1 つの GraphQL の文書の書かれた所。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Section {
    /// 囲みの記号を含まない。
    pub range: TextRange,
    /// `${…}` の範囲。記号を含む。位置の順。中に別の [`Section`] があることもある。
    pub holes: Vec<TextRange>,
    /// テンプレートか。`` \` `` や `\\` は、JavaScript のエスケープ。
    pub is_template: bool,
}

impl Section {
    /// `source` の全体が、1 つの文書。
    #[must_use]
    pub fn whole(source: &str) -> Self {
        Self {
            range: TextRange::at(0, source.len()),
            ..Self::default()
        }
    }

    /// `range` が、この文書のものか。`${…}` の中のものは、別の文書のもの。
    #[must_use]
    pub fn owns(&self, range: TextRange) -> bool {
        let mut holes = self.holes.iter();
        self.range.contains_range(range) && !holes.any(|hole| hole.contains_range(range))
    }

    /// カーソル `offset` が、`${…}` の外の GraphQL にあるか。端も含む。
    #[must_use]
    pub fn touches(&self, offset: u32) -> bool {
        let mut holes = self.holes.iter();
        self.range.touches(offset) && !holes.any(|hole| hole.start < offset && offset < hole.end)
    }
}

/// `source` の中の GraphQL。始まりの順。`${…}` の中のものは、外側のものに重なる。
#[must_use]
pub fn sections(source: &str, host: Host) -> Vec<Section> {
    let mut found = Vec::new();
    if !mentions_graphql(source) {
        return found;
    }
    match host {
        Host::Script => script::scan(source, false, 0, &mut found),
        Host::ScriptWithJsx => script::scan(source, true, 0, &mut found),
        Host::Component => {
            for block in markup::scripts(source) {
                let start = block.range.start as usize;
                // 位置を変えずに、終わりだけを区切る。
                let source = &source[..block.range.end as usize];
                script::scan(source, block.has_jsx, start, &mut found);
            }
        }
    }
    found.sort_by_key(|section| section.range.start);
    found
}

/// `gql`・`graphql`・`GraphQL` のどれかがあるか。
///
/// ほとんどのファイルは、これだけで終わる。どれにもある珍しい文字 `q` を、まとめて探す。
fn mentions_graphql(source: &str) -> bool {
    const BLOCK: usize = 64;
    let bytes = source.as_bytes();
    let is_q = |byte: u8| byte | 0x20 == b'q';
    bytes.chunks(BLOCK).enumerate().any(|(n, block)| {
        // 途中でやめない方が、まとめて比べる命令になる。
        if !block.iter().fold(false, |found, byte| found | is_q(*byte)) {
            return false;
        }
        let mut places = block.iter().enumerate();
        places.any(|(at, byte)| {
            let at = n * BLOCK + at;
            let ends_with = |word: &[u8], q: usize| {
                let start = at.checked_sub(q);
                start.is_some_and(|start| bytes[start..].starts_with(word))
            };
            is_q(*byte)
                && (ends_with(b"gql", 1) || ends_with(b"graphql", 5) || ends_with(b"GraphQL", 5))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_without_the_words_are_skipped() {
        for source in ["", "q", "ql", "sql`a`", "graph ql", "GQL", "query"] {
            assert!(!mentions_graphql(source), "{source}");
        }
        for before in [0, 1, 58, 62, 63, 64, 200] {
            for word in ["gql", "graphql", "GraphQL"] {
                let source = format!("{}{word}", "q".repeat(before));
                assert!(mentions_graphql(&source), "{source}");
            }
        }
    }
}
