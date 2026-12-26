//! 名前を変える編集と、変えなかった所を知らせる文を、相手の受け取れる形にする。

use std::path::Path;

use lsp_types::{
    DocumentChanges, OneOf, OptionalVersionedTextDocumentIdentifier, TextDocumentEdit, TextEdit,
    WorkspaceEdit,
};

use super::places::Places;
use super::query::{Client, Snapshot};
use super::uri;
use crate::declarations::Place;
use crate::locale::{Locale, localized};
use crate::rename::Rename;

/// 場所やファイルを並べる数。
const SHOWN: usize = 5;

pub struct Writer<'a> {
    snapshot: &'a Snapshot,
    client: Client,
    places: Places<'a>,
}

impl<'a> Writer<'a> {
    pub fn new(snapshot: &'a Snapshot, client: Client) -> Self {
        Self {
            snapshot,
            client,
            places: Places::new(snapshot, client),
        }
    }

    /// ファイルの順の `places` の名前を `new` にする編集。読めないファイルがあれば `None`。
    pub fn edit(&mut self, places: &[Place], new: &str) -> Option<WorkspaceEdit> {
        let mut documents = Vec::new();
        for file in places.chunk_by(|one, other| one.path == other.path) {
            let path = &file[0].path;
            let ranges = self.places.ranges(path, file)?.into_iter();
            let edits: Vec<_> = ranges
                .map(|range| TextEdit::new(range, new.to_owned()))
                .collect();
            documents.push((path, self.snapshot.uri(path)?, edits));
        }
        if !self.client.document_changes {
            let changes = documents.into_iter().map(|(_, uri, edits)| (uri, edits));
            return Some(WorkspaceEdit::new(changes.collect()));
        }
        let edits = documents.into_iter().map(|(path, uri, edits)| {
            let document = self.snapshot.documents.get(&**path);
            TextDocumentEdit {
                text_document: OptionalVersionedTextDocumentIdentifier {
                    uri,
                    version: document.map(|document| document.version),
                },
                edits: edits.into_iter().map(OneOf::Left).collect(),
            }
        });
        Some(WorkspaceEdit {
            document_changes: Some(DocumentChanges::Edits(edits.collect())),
            ..WorkspaceEdit::default()
        })
    }

    /// 変えなかった所があれば、利用者に見せる文。
    pub fn notice(&mut self, renamed: &Rename) -> Option<String> {
        let locale = self.client.locale;
        let mut lines = Vec::new();
        if !renamed.shared.is_empty() {
            let (count, places) = (renamed.shared.len(), self.lines(&renamed.shared));
            lines.push(localized!(
                locale,
                "Renamed, but another project also uses these with its own schema, where the old name remains ({count}): {places}",
                "変えた所のうち {count} か所は、別のスキーマのプロジェクトも使っています。そちらの宣言は前の名前のままです: {places}"
            ));
        }
        if !renamed.maybe.is_empty() {
            let (count, places) = (renamed.maybe.len(), self.lines(&renamed.maybe));
            lines.push(localized!(
                locale,
                "Not renamed because it is unclear what they refer to ({count}): {places}",
                "同じ名前で、指すものが分からない {count} か所は変えていません: {places}"
            ));
        }
        if !renamed.outside.is_empty() {
            let (count, places) = (renamed.outside.len(), self.lines(&renamed.outside));
            lines.push(localized!(
                locale,
                "Not renamed because they are outside the workspace or in `node_modules` ({count}): {places}",
                "作業フォルダーの外か node_modules の中にある {count} か所は変えていません: {places}"
            ));
        }
        if !renamed.strings.is_empty() {
            let (count, places) = (renamed.strings.len(), self.lines(&renamed.strings));
            lines.push(localized!(
                locale,
                "The old name remains in strings that select fields ({count}): {places}",
                "フィールドを選ぶ文字列に残る前の名前 {count} か所は変えていません: {places}"
            ));
        }
        if !renamed.unreadable.is_empty() {
            let files = renamed.unreadable.iter();
            let files = files.map(|path| relative(self.snapshot, path)).collect();
            let files = some(files, locale);
            lines.push(localized!(
                locale,
                "These files were not fully checked, because they are unreadable or too large: {files}",
                "読めないか大きすぎるので、確かめきれなかったファイルがあります: {files}"
            ));
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    /// ファイルの順の `places` の、ファイルと行。
    fn lines(&mut self, places: &[Place]) -> String {
        let mut lines: Vec<String> = Vec::new();
        for file in places.chunk_by(|one, other| one.path == other.path) {
            let path = relative(self.snapshot, &file[0].path);
            match self.places.ranges(&file[0].path, file) {
                Some(ranges) => {
                    let ranges = ranges.iter();
                    lines.extend(ranges.map(|range| format!("{path}:{}", range.start.line + 1)));
                }
                None => lines.push(path),
            }
        }
        lines.dedup();
        some(lines, self.client.locale)
    }

    /// ファイルと行。
    pub fn line(&mut self, place: &Place) -> String {
        let path = relative(self.snapshot, &place.path);
        match self.places.range(&place.path, place.range) {
            Some(range) => format!("{path}:{}", range.start.line + 1),
            None => path,
        }
    }
}

/// 作業フォルダーからのパス。複数あれば、フォルダーの名前から書く。
pub fn relative(snapshot: &Snapshot, path: &Path) -> String {
    let folders = &snapshot.folders;
    let is_only = folders.iter().nth(1).is_none();
    let shown = folders.split(path).and_then(|(folder, inner)| {
        if is_only {
            Some(inner)
        } else {
            path.strip_prefix(folder.parent()?).ok()
        }
    });
    uri::readable(&shown.unwrap_or(path).to_string_lossy())
}

/// 初めの [`SHOWN`] 個と、残りの数。
pub fn some(mut names: Vec<String>, locale: Locale) -> String {
    let rest = names.len().saturating_sub(SHOWN);
    names.truncate(SHOWN);
    let shown = names.join(&localized!(locale, ", ", "、"));
    if rest == 0 {
        return shown;
    }
    localized!(
        locale,
        "{shown}, and {rest} more",
        "{shown}、ほか {rest} 件"
    )
}
