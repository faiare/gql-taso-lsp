//! 参照・同じ名前の強調・名前の変更への答え。

use std::sync::atomic::AtomicBool;

use lsp_server::{ErrorCode, ResponseError};
use lsp_types::{DocumentHighlight, DocumentHighlightKind, PrepareRenameResponse};
use serde_json::{Value, json};

use super::places::Places;
use super::pointed::Pointed;
use super::query::{Answer, error};
use super::writer::Writer;
use crate::locale::localized;
use crate::references::{find, find_in_file};
use crate::rename::{self, Refusal};
use crate::resolve::Symbol;

pub fn list(pointed: &Pointed, include_declaration: bool, cancelled: &AtomicBool) -> Value {
    let Some((origin, offset)) = pointed.origin() else {
        return Value::Null;
    };
    let Some(occurrence) = origin.at(offset) else {
        return Value::Null;
    };
    // 取り消された要求の答えは、捨てられる。
    let Some(found) = find(&origin, occurrence, cancelled) else {
        return Value::Null;
    };
    let mut places = found.references;
    if include_declaration {
        places.extend(found.declarations);
        places.sort_unstable();
    }
    json!(Places::new(pointed.snapshot, pointed.client).locations(&places))
}

pub fn highlights(pointed: &Pointed) -> Value {
    let Some((origin, offset)) = pointed.origin() else {
        return Value::Null;
    };
    let Some(occurrence) = origin.at(offset) else {
        return Value::Null;
    };
    let found = find_in_file(&origin, occurrence);
    let mut places = Places::new(pointed.snapshot, pointed.client);
    let mut highlights = Vec::new();
    for (found, kind) in [
        (found.declarations, DocumentHighlightKind::WRITE),
        (found.references, DocumentHighlightKind::READ),
    ] {
        let ranges = places.ranges(&pointed.path.into(), &found);
        let ranges = ranges.into_iter().flatten();
        highlights.extend(ranges.map(|range| DocumentHighlight {
            range,
            kind: Some(kind),
        }));
    }
    highlights.sort_by_key(|highlight| highlight.range.start);
    json!(highlights)
}

pub fn prepare(pointed: &Pointed) -> Result<Value, ResponseError> {
    let Some((origin, offset)) = pointed.origin() else {
        return Ok(Value::Null);
    };
    let Some(occurrence) = origin.at(offset) else {
        return Ok(Value::Null);
    };
    rename::prepare(&origin, occurrence).map_err(|refusal| refused(pointed, &refusal))?;
    Ok(json!(PrepareRenameResponse::RangeWithPlaceholder {
        range: pointed.range(&origin, occurrence.range),
        placeholder: occurrence.symbol.name().to_owned(),
    }))
}

pub fn rename(
    pointed: &Pointed,
    new: &str,
    cancelled: &AtomicBool,
) -> Result<Answer, ResponseError> {
    let locale = pointed.client.locale;
    let occurrence = pointed
        .origin()
        .and_then(|(origin, offset)| Some((origin, origin.at(offset)?)));
    let Some((origin, occurrence)) = occurrence else {
        let message = localized!(
            locale,
            "There is nothing to rename here",
            "ここには、名前を変えられるものがない"
        );
        return Err(error(ErrorCode::RequestFailed, &message));
    };
    // 名前の前の印は、付けて打っても外す。
    let mark = match occurrence.symbol {
        Symbol::Variable { .. } => "$",
        Symbol::Directive(_) => "@",
        _ => "",
    };
    let new = new.strip_prefix(mark).unwrap_or(new);
    let renamed = rename::rename(&origin, occurrence, new, cancelled);
    let renamed = renamed.map_err(|refusal| refused(pointed, &refusal))?;
    let mut writer = Writer::new(pointed.snapshot, pointed.client);
    let Some(edit) = writer.edit(&renamed.edits, new) else {
        let message = localized!(
            locale,
            "Cannot read a file to change",
            "変えるファイルを読めない"
        );
        return Err(error(ErrorCode::RequestFailed, &message));
    };
    Ok(Answer {
        value: json!(edit),
        notice: writer.notice(&renamed),
    })
}

/// 変えられない理由。場所があれば添える。
fn refused(pointed: &Pointed, refusal: &Refusal) -> ResponseError {
    let mut message = refusal.text(pointed.client.locale);
    if let Some(place) = refusal.place() {
        let mut writer = Writer::new(pointed.snapshot, pointed.client);
        let place = writer.line(place);
        message += &localized!(pointed.client.locale, " ({place})", "（{place}）");
    }
    error(ErrorCode::RequestFailed, &message)
}
