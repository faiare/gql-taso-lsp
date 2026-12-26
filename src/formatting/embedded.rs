//! TypeScript などに埋め込んだ文書の整形。
//!
//! Prettier が整形する書き方だけを、同じ形にする。ほかの書き方と、同じにできないものは変えない。

use super::edits::Side;
use super::{Edit, LIMIT, MAX_OUTPUT, Options, Unformatted, settled, with_newlines_of};
use crate::embedded::Section;
use crate::syntax::{Language, Tree};
use crate::text::TextRange;

/// `range` を含む 1 つの文書を整形する編集。
pub fn format(tree: &Tree, range: TextRange, options: Options) -> Result<Vec<Edit>, Unformatted> {
    let source = &*tree.source;
    let mut sections = tree.sections.iter().rev();
    let section = sections.find(|section| section.range.contains_range(range));
    let section = section.ok_or(Unformatted::Unsure)?;
    let written = section.range.of(source);
    // エスケープを読むと、書かれたものと位置がずれる。BOM は、字句の間から消えてしまう。
    if !section.holes.is_empty() || written.contains(['\\', '\u{feff}']) {
        return Err(Unformatted::Unsure);
    }
    // `${…}` の中の字下げは、外側のテンプレートで決まる。
    if tree.has_holes_around(section.range) || !is_known_to_prettier(source, section) {
        return Err(Unformatted::Unsure);
    }
    let own = Side::new(source, section)?;
    let piece = Tree::parse(written, Language::GraphQl);
    if !piece.errors.is_empty() || piece.document.definitions.is_empty() {
        return Err(Unformatted::Unsure);
    }

    let before = &source[..section.range.start as usize];
    let line = &before[before.rfind('\n').map_or(0, |newline| newline + 1)..];
    let code = line.trim_start_matches([' ', '\t']);
    // Prettier は、折り返した三項演算子の中を、行の字下げより深くする。
    if code.starts_with(['?', ':']) {
        return Err(Unformatted::Unsure);
    }
    let margin = &line[..line.len() - code.len()];
    let columns = margin.chars().map(|character| match character {
        '\t' => options.tab_width,
        _ => 1,
    });
    let columns = columns.sum::<usize>() + options.tab_width;
    let body = settled(&piece, options, LIMIT.saturating_sub(columns))?;

    let unit = if options.uses_tabs {
        "\t".to_owned()
    } else {
        " ".repeat(options.tab_width)
    };
    let mut output = String::from("\n");
    for line in body.trim_end_matches('\n').split('\n') {
        if !line.is_empty() {
            output.extend([margin, &unit, line]);
        }
        // 1 行の字下げも、いくらでも長く書ける。
        if output.len() > MAX_OUTPUT {
            return Err(Unformatted::TooLarge);
        }
        output.push('\n');
    }
    output += margin;
    let output = with_newlines_of(source, output);
    own.edits_to(&output, section.range.start, Some(range))
}

/// Prettier が GraphQL として整形する書き方か。`` gql(`…`) `` や `#graphql` は、GraphQL とみなさない。
///
/// Prettier の src/language-js/embed/graphql.js の `isGraphQL` と比べて、確かなものだけを選ぶ。
fn is_known_to_prettier(source: &str, section: &Section) -> bool {
    let before = source[..section.range.start as usize].strip_suffix('`');
    let Some(before) = before.map(str::trim_end) else {
        return false;
    };
    // 名前 `name` で終わり、ほかのもののメンバーではないか。
    let ends_with = |text: &str, name: &str| {
        text.strip_suffix(name).is_some_and(|rest| {
            let is_word =
                |character: char| character.is_alphanumeric() || "_$#".contains(character);
            !rest.ends_with(is_word) && !rest.trim_end().ends_with('.')
        })
    };
    before.ends_with("/* GraphQL */")
        || ["gql", "graphql", "graphql.experimental"]
            .iter()
            .any(|tag| ends_with(before, tag))
        || before
            .strip_suffix('(')
            .is_some_and(|before| ends_with(before.trim_end(), "graphql"))
}
