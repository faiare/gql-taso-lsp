//! introspection の結果の JSON を、宣言の要約にする。
//!
//! 名前の範囲は、JSON に書かれた `"name"` の値の、引用符の中。説明と既定の値の範囲は、引用符も含む。
//! 位置が要るので、`serde_json` でなく自分で読む。形は仕様の「Schema Introspection」。

use std::sync::Arc;

use foldhash::{HashSet, HashSetExt as _};

use crate::index::{
    DirectiveSummary, FieldSummary, Fields, FileSummary, InputSummary, Name, Reference,
    SchemaSummary, TypeRef, TypeSummary, ValueSummary, Wrapper, is_builtin_directive,
    is_builtin_type,
};
use crate::syntax::ast::{DirectiveLocation, OperationKind, StringValue, TypeKind};
use crate::syntax::strings;
use crate::text::TextRange;

/// `@deprecated` に理由を書かないときの理由。
const NO_REASON: &str = "No longer supported";

/// 型の参照の、リストと `!` の深さの上限。
const MAX_WRAPPERS: usize = 100;

/// `{"data": {"__schema": …}}` か `{"__schema": …}` の宣言。ほかの JSON か、壊れていれば `None`。
///
/// 初めからある型とディレクティブは除く。
#[must_use]
pub fn summarize(source: &str) -> Option<FileSummary> {
    let mut reader = Reader {
        source,
        at: 0,
        names: HashSet::new(),
        has_deprecation: None,
    };
    let mut found = None;
    if !reader.is_next(b'{') {
        return None;
    }
    reader.object(|reader, key| match key.of(source) {
        "__schema" => {
            found = Some(reader.schema(key)?);
            Some(())
        }
        "data" if reader.is_next(b'{') => reader.object(|reader, key| {
            if key.of(source) != "__schema" {
                return reader.skip();
            }
            found = Some(reader.schema(key)?);
            Some(())
        }),
        _ => reader.skip(),
    })?;
    reader.space();
    found.filter(|_| reader.at == source.len())
}

/// JSON の値を、頭から順に読む。`None` は、壊れているか、決まった形でないこと。
struct Reader<'a> {
    source: &'a str,
    at: usize,
    names: HashSet<Name>,
    /// どの引数と input のフィールドにも `isDeprecated` があるか。1 つもなければ `None`。
    has_deprecation: Option<bool>,
}

impl<'a> Reader<'a> {
    fn space(&mut self) {
        let rest = &self.source.as_bytes()[self.at..];
        let is_space = |byte: &u8| matches!(byte, b' ' | b'\n' | b'\r' | b'\t');
        self.at += rest.iter().take_while(|byte| is_space(byte)).count();
    }

    fn is_next(&mut self, byte: u8) -> bool {
        self.space();
        self.source.as_bytes().get(self.at) == Some(&byte)
    }

    fn eat(&mut self, byte: u8) -> bool {
        let is_next = self.is_next(byte);
        self.at += usize::from(is_next);
        is_next
    }

    /// 次が `word` なら読み進める。
    fn eat_word(&mut self, word: &str) -> bool {
        self.space();
        let is_next = self.source.as_bytes()[self.at..].starts_with(word.as_bytes());
        self.at += if is_next { word.len() } else { 0 };
        is_next
    }

    /// 文字列の、引用符も含む範囲。
    fn string(&mut self) -> Option<TextRange> {
        self.space();
        let start = self.at;
        if !self.eat(b'"') {
            return None;
        }
        let bytes = self.source.as_bytes();
        loop {
            match bytes.get(self.at)? {
                b'"' => break,
                b'\\' => self.at += 2,
                _ => self.at += 1,
            }
        }
        self.at += 1;
        Some(TextRange::at(start, self.at - start))
    }

    /// 文字列か `null`。
    fn text(&mut self) -> Option<Option<TextRange>> {
        if self.eat_word("null") {
            return Some(None);
        }
        self.string().map(Some)
    }

    /// 項目ごとに、名前の範囲（引用符の中）を `read` に渡す。`null` なら、項目がないのと同じ。
    fn object(&mut self, mut read: impl FnMut(&mut Self, TextRange) -> Option<()>) -> Option<()> {
        self.items(b'{', b'}', |reader| {
            let key = inside(reader.string()?);
            if !reader.eat(b':') {
                return None;
            }
            read(reader, key)
        })
    }

    fn array(&mut self, read: impl FnMut(&mut Self) -> Option<()>) -> Option<()> {
        self.items(b'[', b']', read)
    }

    fn items(
        &mut self,
        open: u8,
        close: u8,
        mut read: impl FnMut(&mut Self) -> Option<()>,
    ) -> Option<()> {
        if self.eat_word("null") {
            return Some(());
        }
        if !self.eat(open) {
            return None;
        }
        if self.eat(close) {
            return Some(());
        }
        loop {
            read(self)?;
            if self.eat(close) {
                return Some(());
            }
            if !self.eat(b',') {
                return None;
            }
        }
    }

    /// 値を 1 つ読み飛ばす。使わない所なので、括弧の釣り合いだけを確かめる。深くても、再帰しない。
    fn skip(&mut self) -> Option<()> {
        let mut depth = 0_usize;
        loop {
            self.space();
            match self.source.as_bytes().get(self.at)? {
                b'"' => {
                    self.string()?;
                }
                b'{' | b'[' => {
                    self.at += 1;
                    depth += 1;
                    continue;
                }
                b'}' | b']' => {
                    self.at += 1;
                    depth = depth.checked_sub(1)?;
                }
                b',' | b':' if depth > 0 => {
                    self.at += 1;
                    continue;
                }
                _ => {
                    let rest = &self.source.as_bytes()[self.at..];
                    let is_word = |byte: &u8| byte.is_ascii_alphanumeric() || b"+-.".contains(byte);
                    let length = rest.iter().take_while(|byte| is_word(byte)).count();
                    if length == 0 {
                        return None;
                    }
                    self.at += length;
                }
            }
            if depth == 0 {
                return Some(());
            }
        }
    }

    // 宣言。

    fn name(&mut self, quoted: TextRange) -> Reference {
        let string = StringValue {
            range: quoted,
            is_block: false,
        };
        let name = self.share(&strings::value(self.source, string));
        Reference {
            name,
            range: inside(quoted),
        }
    }

    fn schema(&mut self, keyword: TextRange) -> Option<FileSummary> {
        let source = self.source;
        let mut file = FileSummary::default();
        let mut roots = Vec::new();
        let mut description = None;
        let mut types = None;
        let mut has_string = false;
        self.space();
        let start = self.at;
        self.object(|reader, key| {
            let mut root = |reader: &mut Self, kind| {
                if let Some(name) = reader.named()? {
                    roots.push((kind, name));
                }
                Some(())
            };
            match key.of(source) {
                "queryType" => root(reader, OperationKind::Query),
                "mutationType" => root(reader, OperationKind::Mutation),
                "subscriptionType" => root(reader, OperationKind::Subscription),
                "description" => {
                    description = reader.text()?;
                    Some(())
                }
                "types" => {
                    let mut found = Vec::new();
                    reader.array(|reader| {
                        let ty = reader.ty()?;
                        has_string |= *ty.name == *"String";
                        if !is_builtin_type(&ty.name) {
                            found.push(Arc::new(ty));
                        }
                        Some(())
                    })?;
                    types = Some(found);
                    Some(())
                }
                "directives" => reader.array(|reader| {
                    let directive = reader.directive()?;
                    if !is_builtin_directive(&directive.name) {
                        file.directives.push(Arc::new(directive));
                    }
                    Some(())
                }),
                _ => reader.skip(),
            }
        })?;
        file.types = types?;
        // introspection の型が使うので、必ず入る。なければ、ほかの型も除くか置き換えた写し。
        file.hides_declarations = !has_string;
        file.hides_inputs = self.has_deprecation != Some(true);
        file.schemas.push(SchemaSummary {
            is_extension: false,
            range: TextRange::at(start, self.at - start),
            keyword,
            description,
            roots: roots.into(),
            directives: Box::default(),
        });
        Some(file)
    }

    /// `{"name": …}`。`null` なら `None`。
    fn named(&mut self) -> Option<Option<Reference>> {
        let source = self.source;
        let mut name = None;
        self.object(|reader, key| {
            if key.of(source) != "name" {
                return reader.skip();
            }
            name = reader.text()?;
            Some(())
        })?;
        Some(name.map(|name| self.name(name)))
    }

    fn references(&mut self) -> Option<Box<[Reference]>> {
        let mut found = Vec::new();
        self.array(|reader| {
            found.push(reader.named()??);
            Some(())
        })?;
        Some(found.into())
    }

    fn ty(&mut self) -> Option<TypeSummary> {
        let source = self.source;
        let (mut kind, mut name, mut description) = (None, None, None);
        let (mut fields, mut inputs, mut values) = (Vec::new(), Vec::new(), Vec::new());
        let (mut interfaces, mut members) = (Box::default(), Box::default());
        let mut directives = Vec::new();
        self.space();
        let start = self.at;
        if !self.is_next(b'{') {
            return None;
        }
        self.object(|reader, key| {
            match key.of(source) {
                "kind" => kind = Some(type_kind(inside(reader.string()?).of(source))?),
                "name" => name = Some(reader.string()?),
                "description" => description = reader.text()?,
                "fields" => reader.array(|reader| {
                    fields.push(reader.field()?);
                    Some(())
                })?,
                "inputFields" => inputs = reader.inputs()?,
                "enumValues" => reader.array(|reader| {
                    values.push(reader.value()?);
                    Some(())
                })?,
                "interfaces" => interfaces = reader.references()?,
                "possibleTypes" => members = reader.references()?,
                "specifiedByURL" | "specifiedByUrl" if reader.text()?.is_some() => {
                    directives.push(reader.share("specifiedBy"));
                }
                "specifiedByURL" | "specifiedByUrl" => {}
                "isOneOf" if reader.eat_word("true") => directives.push(reader.share("oneOf")),
                _ => reader.skip()?,
            }
            Some(())
        })?;
        let kind = kind?;
        let name = self.name(name?);
        Some(TypeSummary {
            kind,
            is_extension: false,
            name: name.name,
            name_range: name.range,
            range: TextRange::at(start, self.at - start),
            description,
            interfaces,
            directives: directives.into(),
            fields: Fields::new(fields.into()),
            inputs: inputs.into(),
            values: values.into(),
            // インターフェースにも書かれるが、実装する型の側に、同じことが書かれている。
            members: if kind == TypeKind::Union {
                members
            } else {
                Box::default()
            },
        })
    }

    fn share(&mut self, name: &str) -> Name {
        if let Some(known) = self.names.get(name) {
            return known.clone();
        }
        let name = Name::from(name);
        self.names.insert(name.clone());
        name
    }

    /// 名前のある宣言。フィールド・引数・enum の値・ディレクティブが、同じ項目を持つ。
    ///
    /// ほかの項目は `read` で読む。`read` が偽を返したら読み飛ばす。
    fn element(
        &mut self,
        mut read: impl FnMut(&mut Self, &'a str) -> Option<bool>,
    ) -> Option<Element> {
        let source = self.source;
        let (mut name, mut description, mut reason) = (None, None, None);
        let mut is_deprecated = None;
        self.object(|reader, key| {
            match key.of(source) {
                "name" => name = Some(reader.string()?),
                "description" => description = reader.text()?,
                "isDeprecated" => {
                    is_deprecated = Some(reader.eat_word("true"));
                    if is_deprecated == Some(false) {
                        reader.skip()?;
                    }
                }
                "deprecationReason" => reason = reader.text()?,
                key => {
                    if !read(reader, key)? {
                        reader.skip()?;
                    }
                }
            }
            Some(())
        })?;
        let name = self.name(name?);
        let reason = reason.map(|reason| self.name(reason).name);
        let deprecated = match reason {
            Some(reason) if *reason != *NO_REASON => Some(reason),
            reason => (is_deprecated == Some(true) || reason.is_some()).then(|| self.share("")),
        };
        let directives = deprecated
            .iter()
            .map(|_| self.share("deprecated"))
            .collect();
        Some(Element {
            name,
            description,
            deprecated,
            has_deprecation: is_deprecated.is_some(),
            directives,
        })
    }

    fn field(&mut self) -> Option<FieldSummary> {
        let (mut arguments, mut ty) = (Vec::new(), None);
        let element = self.element(|reader, key| {
            match key {
                "args" => arguments = reader.inputs()?,
                "type" => ty = Some(reader.type_ref()?),
                _ => return Some(false),
            }
            Some(true)
        })?;
        Some(FieldSummary {
            name: element.name.name,
            name_range: element.name.range,
            description: element.description,
            arguments: arguments.into(),
            ty: Some(ty?),
            directives: element.directives,
            deprecated: element.deprecated,
            // 書き出されたものは、書き換えた後の形。
            is_rewritten: false,
        })
    }

    fn inputs(&mut self) -> Option<Vec<InputSummary>> {
        let mut inputs = Vec::new();
        self.array(|reader| {
            let (mut ty, mut default) = (None, None);
            let element = reader.element(|reader, key| {
                match key {
                    "type" => ty = Some(reader.type_ref()?),
                    "defaultValue" => default = reader.text()?,
                    _ => return Some(false),
                }
                Some(true)
            })?;
            let has_deprecation = reader.has_deprecation.unwrap_or(true);
            reader.has_deprecation = Some(has_deprecation && element.has_deprecation);
            inputs.push(InputSummary {
                name: element.name.name,
                name_range: element.name.range,
                description: element.description,
                ty: Some(ty?),
                default,
                directives: element.directives,
                deprecated: element.deprecated,
            });
            Some(())
        })?;
        Some(inputs)
    }

    fn value(&mut self) -> Option<ValueSummary> {
        let element = self.element(|_, _| Some(false))?;
        Some(ValueSummary {
            name: element.name.name,
            name_range: element.name.range,
            description: element.description,
            directives: element.directives,
            deprecated: element.deprecated,
        })
    }

    fn directive(&mut self) -> Option<DirectiveSummary> {
        let source = self.source;
        let (mut arguments, mut locations) = (Vec::new(), Vec::new());
        let mut is_repeatable = false;
        self.space();
        let start = self.at;
        let element = self.element(|reader, key| {
            match key {
                "args" => arguments = reader.inputs()?,
                "locations" => reader.array(|reader| {
                    let name = inside(reader.string()?);
                    // 知らない所は、新しい仕様のもの。
                    locations.extend(DirectiveLocation::of(name.of(source)));
                    Some(())
                })?,
                "isRepeatable" if reader.eat_word("true") => is_repeatable = true,
                _ => return Some(false),
            }
            Some(true)
        })?;
        Some(DirectiveSummary {
            name: element.name.name,
            name_range: element.name.range,
            range: TextRange::at(start, self.at - start),
            description: element.description,
            arguments: arguments.into(),
            directives: element.directives,
            deprecated: element.deprecated,
            is_repeatable,
            locations: locations.into(),
        })
    }

    fn type_ref(&mut self) -> Option<TypeRef> {
        // 内側から順。
        let mut wrappers = Vec::new();
        let name = self.unwrapped(&mut wrappers, 0)?;
        wrappers.reverse();
        Some(TypeRef {
            name: name.name,
            name_range: name.range,
            wrappers: wrappers.into(),
        })
    }

    fn unwrapped(&mut self, wrappers: &mut Vec<Wrapper>, depth: usize) -> Option<Reference> {
        if depth > MAX_WRAPPERS {
            return None;
        }
        let source = self.source;
        let (mut wrapper, mut name, mut inner) = (None, None, None);
        self.object(|reader, key| {
            match key.of(source) {
                "kind" => {
                    wrapper = match inside(reader.string()?).of(source) {
                        "LIST" => Some(Wrapper::List),
                        "NON_NULL" => Some(Wrapper::NonNull),
                        _ => None,
                    }
                }
                "name" => name = reader.text()?,
                "ofType" if reader.is_next(b'{') => {
                    inner = Some(reader.unwrapped(wrappers, depth + 1)?);
                }
                _ => reader.skip()?,
            }
            Some(())
        })?;
        match wrapper {
            Some(wrapper) => {
                wrappers.push(wrapper);
                inner
            }
            None => name.map(|name| self.name(name)),
        }
    }
}

struct Element {
    name: Reference,
    /// `isDeprecated` が書かれているか。
    has_deprecation: bool,
    description: Option<TextRange>,
    deprecated: Option<Name>,
    directives: Box<[Name]>,
}

/// 引用符の中。
fn inside(quoted: TextRange) -> TextRange {
    TextRange::new(quoted.start + 1, quoted.end - 1)
}

fn type_kind(name: &str) -> Option<TypeKind> {
    Some(match name {
        "SCALAR" => TypeKind::Scalar,
        "OBJECT" => TypeKind::Object,
        "INTERFACE" => TypeKind::Interface,
        "UNION" => TypeKind::Union,
        "ENUM" => TypeKind::Enum,
        "INPUT_OBJECT" => TypeKind::Input,
        _ => return None,
    })
}
