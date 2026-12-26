//! 1 つのファイルの宣言の要約。構文木を手放した後も、索引に残す。
//!
//! 説明と既定の値は、範囲だけを持つ。読むときは、ソースから取り出す。

use std::fmt;
use std::ops::Deref;
use std::sync::Arc;

use foldhash::{HashSet, HashSetExt as _};

use crate::frameworks::rewrites_field;
use crate::syntax::Tree;
use crate::syntax::ast::{self, Definition, DirectiveLocation, OperationKind, TypeKind};
use crate::text::TextRange;

/// 名前。1 つのファイルの中では、同じ文字列を共有する。
pub type Name = Arc<str>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileSummary {
    pub types: Vec<Arc<TypeSummary>>,
    pub directives: Vec<Arc<DirectiveSummary>>,
    pub schemas: Vec<SchemaSummary>,
    pub operations: Vec<Arc<OperationSummary>>,
    pub fragments: Vec<Arc<FragmentSummary>>,
    /// スキーマの側で使っているディレクティブの名前。重ならない。
    pub applied: Vec<Name>,
    /// 構文の誤りか、スキーマの中の `${…}` があり、読めていない宣言があるかもしれない。
    pub is_broken: bool,
    /// 読めなかった所に、スキーマの宣言があるかもしれないか。
    pub hides_declarations: bool,
    /// 操作かフラグメントの中に `${…}` があり、使っているフラグメントを読めていないかもしれないか。
    pub hides_uses: bool,
    /// 廃止された引数と input のフィールドが、除かれているかもしれないか。introspection の結果は、尋ね方で変わる。
    pub hides_inputs: bool,
}

impl FileSummary {
    /// スキーマの側の宣言があるか。
    #[must_use]
    pub fn declares(&self) -> bool {
        !(self.types.is_empty() && self.directives.is_empty() && self.schemas.is_empty())
    }

    /// スキーマの側と、クエリの側の、重ねるものの数。
    #[must_use]
    pub fn sizes(&self) -> (usize, usize) {
        let interfaces = self.types.iter().map(|ty| ty.interfaces.len());
        let roots = self.schemas.iter().map(|schema| 1 + schema.roots.len());
        let named = self.types.len() + self.directives.len() + self.applied.len();
        (
            named + interfaces.sum::<usize>() + roots.sum::<usize>(),
            self.operations.len() + self.fragments.len(),
        )
    }

    /// クエリの側の定義があるか。
    #[must_use]
    pub fn queries(&self) -> bool {
        !(self.operations.is_empty() && self.fragments.is_empty())
    }

    /// スキーマの側が、位置も含めて `other` と同じか。
    #[must_use]
    pub fn declares_same(&self, other: &Self) -> bool {
        self.is_broken == other.is_broken
            && self.hides_declarations == other.hides_declarations
            && self.hides_inputs == other.hides_inputs
            && self.types == other.types
            && self.directives == other.directives
            && self.schemas == other.schemas
            && self.applied == other.applied
    }
}

/// 書かれた名前。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    pub name: Name,
    pub range: TextRange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Wrapper {
    List,
    NonNull,
}

/// 型の参照。
#[derive(Clone, Debug, PartialEq)]
pub struct TypeRef {
    /// リストと `!` を外した名前。
    pub name: Name,
    pub name_range: TextRange,
    /// 外側から順の、リストと `!`。
    pub wrappers: Box<[Wrapper]>,
}

impl TypeRef {
    #[must_use]
    pub fn is_non_null(&self) -> bool {
        self.wrappers.first() == Some(&Wrapper::NonNull)
    }

    /// 書き方が同じか。位置は比べない。
    #[must_use]
    pub fn is_same(&self, other: &Self) -> bool {
        self.view() == other.view()
    }

    #[must_use]
    pub fn view(&self) -> TypeView<'_> {
        TypeView {
            name: &self.name,
            wrappers: &self.wrappers,
        }
    }
}

impl fmt::Display for TypeRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.view().fmt(f)
    }
}

/// [`TypeRef`] の、外側を外していける写し。位置は持たない。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TypeView<'a> {
    pub name: &'a str,
    pub wrappers: &'a [Wrapper],
}

impl TypeView<'_> {
    #[must_use]
    pub fn is_non_null(self) -> bool {
        self.wrappers.first() == Some(&Wrapper::NonNull)
    }

    /// 外側の `!` を外したもの。
    #[must_use]
    pub fn nullable(self) -> Self {
        let wrappers = self.wrappers.strip_prefix(&[Wrapper::NonNull]);
        Self {
            wrappers: wrappers.unwrap_or(self.wrappers),
            ..self
        }
    }

    /// リストの要素の型。外側がリストでなければ `None`。
    #[must_use]
    pub fn item(self) -> Option<Self> {
        let wrappers = self.wrappers.strip_prefix(&[Wrapper::List])?;
        Some(Self { wrappers, ..self })
    }
}

impl fmt::Display for TypeView<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for wrapper in self.wrappers {
            if *wrapper == Wrapper::List {
                f.write_str("[")?;
            }
        }
        f.write_str(self.name)?;
        for wrapper in self.wrappers.iter().rev() {
            f.write_str(match wrapper {
                Wrapper::List => "]",
                Wrapper::NonNull => "!",
            })?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TypeSummary {
    pub kind: TypeKind,
    /// `extend` か。
    pub is_extension: bool,
    pub name: Name,
    pub name_range: TextRange,
    pub range: TextRange,
    pub description: Option<TextRange>,
    pub interfaces: Box<[Reference]>,
    pub directives: Box<[Name]>,
    pub fields: Fields,
    pub inputs: Box<[InputSummary]>,
    pub values: Box<[ValueSummary]>,
    pub members: Box<[Reference]>,
}

/// 書かれた順のフィールド。
#[derive(Clone, Debug, PartialEq)]
pub struct Fields {
    all: Box<[FieldSummary]>,
    /// [`Self::WIDE`] より多いときの、`all` の番号を名前の順に並べたもの。少なければ空。
    by_name: Box<[u32]>,
}

impl Fields {
    /// 名前で引けるようにする数。少ないうちは、順に見ても変わらない。
    const WIDE: usize = 1000;

    #[must_use]
    pub fn new(all: Box<[FieldSummary]>) -> Self {
        let mut by_name = Vec::new();
        if all.len() > Self::WIDE {
            by_name.extend((0..).take(all.len()));
            // 同じ名前のものは、書かれた順のまま。
            by_name.sort_by(|a: &u32, b| all[*a as usize].name.cmp(&all[*b as usize].name));
        }
        Self {
            all,
            by_name: by_name.into(),
        }
    }

    /// 名前が `name` のもの。書かれた順。
    pub fn named(&self, name: &str) -> impl Iterator<Item = &FieldSummary> {
        let field = |at: &u32| &self.all[*at as usize];
        let start = self.by_name.partition_point(|at| *field(at).name < *name);
        let known = self.by_name[start..].iter().map(field);
        let known = known.take_while(move |field| *field.name == *name);
        let all = if self.by_name.is_empty() {
            &self.all[..]
        } else {
            &[]
        };
        known.chain(all.iter().filter(move |field| *field.name == *name))
    }
}

impl<'a> IntoIterator for &'a Fields {
    type Item = &'a FieldSummary;
    type IntoIter = std::slice::Iter<'a, FieldSummary>;

    fn into_iter(self) -> Self::IntoIter {
        self.all.iter()
    }
}

impl Deref for Fields {
    type Target = [FieldSummary];

    fn deref(&self) -> &[FieldSummary] {
        &self.all
    }
}

/// type か interface のフィールド。
#[derive(Clone, Debug, PartialEq)]
pub struct FieldSummary {
    pub name: Name,
    pub name_range: TextRange,
    pub description: Option<TextRange>,
    pub arguments: Box<[InputSummary]>,
    /// 書きかけなら `None`。
    pub ty: Option<TypeRef>,
    pub directives: Box<[Name]>,
    /// `@deprecated` の理由。理由を書いていなければ空。
    pub deprecated: Option<Name>,
    /// ディレクティブが書き換えるので、結果の型と引数は、書かれたとおりではない。
    pub is_rewritten: bool,
}

/// 引数か、input のフィールド。
#[derive(Clone, Debug, PartialEq)]
pub struct InputSummary {
    pub name: Name,
    pub name_range: TextRange,
    pub description: Option<TextRange>,
    pub ty: Option<TypeRef>,
    /// 既定の値の書かれた範囲。
    pub default: Option<TextRange>,
    pub directives: Box<[Name]>,
    pub deprecated: Option<Name>,
}

impl InputSummary {
    /// 省けないか。
    #[must_use]
    pub fn is_required(&self) -> bool {
        self.default.is_none() && self.ty.as_ref().is_some_and(TypeRef::is_non_null)
    }
}

/// enum の値。
#[derive(Clone, Debug, PartialEq)]
pub struct ValueSummary {
    pub name: Name,
    pub name_range: TextRange,
    pub description: Option<TextRange>,
    pub directives: Box<[Name]>,
    pub deprecated: Option<Name>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DirectiveSummary {
    pub name: Name,
    pub name_range: TextRange,
    pub range: TextRange,
    pub description: Option<TextRange>,
    pub arguments: Box<[InputSummary]>,
    pub directives: Box<[Name]>,
    pub deprecated: Option<Name>,
    pub is_repeatable: bool,
    pub locations: Box<[DirectiveLocation]>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SchemaSummary {
    pub is_extension: bool,
    pub range: TextRange,
    pub keyword: TextRange,
    pub description: Option<TextRange>,
    pub roots: Box<[(OperationKind, Reference)]>,
    pub directives: Box<[Name]>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OperationSummary {
    pub kind: OperationKind,
    /// 名前がなければ `None`。
    pub name: Option<Reference>,
    pub range: TextRange,
    /// 直接に使うフラグメントの名前。重ならない。
    pub spreads: Box<[Name]>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FragmentSummary {
    pub name: Name,
    pub name_range: TextRange,
    pub range: TextRange,
    pub description: Option<TextRange>,
    pub type_condition: Option<Reference>,
    /// 直接に使うフラグメントの名前。重ならない。
    pub spreads: Box<[Name]>,
}

/// 構文木の宣言の要約。名前のない宣言は入れない。
#[must_use]
pub fn summarize(tree: &Tree) -> FileSummary {
    let mut names = Names {
        tree,
        known: HashSet::new(),
    };
    let mut file = FileSummary {
        is_broken: !tree.errors.is_empty() || has_hidden_declarations(tree),
        hides_declarations: hides_declarations(tree) || has_hidden_declarations(tree),
        hides_uses: hides_uses(tree),
        ..FileSummary::default()
    };
    let mut applied = HashSet::new();
    for definition in &tree.document.definitions {
        match definition {
            Definition::Operation(node) => file.operations.push(Arc::new(OperationSummary {
                kind: node.kind,
                name: node.name.map(|name| names.reference(name)),
                range: node.range,
                spreads: names.spreads(node.selection_set.as_ref()),
            })),
            Definition::Fragment(node) => {
                let Some(name) = node.name else {
                    continue;
                };
                file.fragments.push(Arc::new(FragmentSummary {
                    name: names.get(name),
                    name_range: name.range,
                    range: node.range,
                    description: description(node.description),
                    type_condition: node.type_condition.map(|name| names.reference(name)),
                    spreads: names.spreads(node.selection_set.as_ref()),
                }));
            }
            Definition::Schema(node) => {
                let roots = node.roots.iter().filter_map(|root| {
                    let kind = OperationKind::of(tree.text(root.operation))?;
                    Some((kind, names.reference(root.ty?)))
                });
                let roots = roots.collect();
                let directives = names.applied(&node.directives, &mut applied);
                file.schemas.push(SchemaSummary {
                    is_extension: node.extend.is_some(),
                    range: node.range,
                    keyword: node.keyword,
                    description: description(node.description),
                    roots,
                    directives,
                });
            }
            Definition::Type(node) => {
                if let Some(name) = node.name {
                    let summary = names.ty(node, name, &mut applied);
                    file.types.push(Arc::new(summary));
                }
            }
            Definition::Directive(node) => {
                let Some(name) = node.name else {
                    continue;
                };
                let directives = names.applied(&node.directives, &mut applied);
                // 拡張は、ディレクティブを足すだけ。
                if node.extend.is_some() {
                    continue;
                }
                let locations = node.locations.iter();
                file.directives.push(Arc::new(DirectiveSummary {
                    name: names.get(name),
                    name_range: name.range,
                    range: node.range,
                    description: description(node.description),
                    arguments: names.inputs(&node.arguments, &mut applied),
                    directives,
                    deprecated: names.deprecated(&node.directives),
                    is_repeatable: node.repeatable.is_some(),
                    locations: locations
                        .filter_map(|name| DirectiveLocation::of(tree.text(*name)))
                        .collect(),
                }));
            }
        }
    }
    file.applied = applied.into_iter().collect();
    file.applied.sort_unstable();
    file.types.shrink_to_fit();
    file
}

/// 構文木に書かれた型。書きかけなら `None`。
#[must_use]
pub fn type_ref(tree: &Tree, ty: &ast::Type) -> Option<TypeRef> {
    let mut names = Names {
        tree,
        known: HashSet::new(),
    };
    names.type_ref(Some(ty))
}

/// スキーマの文書に、`${…}` があるか。クエリの側のものは、フラグメントなので関わらない。
fn has_hidden_declarations(tree: &Tree) -> bool {
    let mut sections = tree.sections.iter();
    sections.any(|section| {
        let range = section.range;
        let definitions = &tree.document.definitions;
        let from = definitions.partition_point(|one| one.range().start < range.start);
        let inside = definitions[from..].iter();
        let mut inside = inside.take_while(|one| one.range().start <= range.end);
        !section.holes.is_empty()
            && inside.any(|definition| {
                range.contains_range(definition.range()) && !definition.is_query()
            })
    })
}

fn description(string: Option<ast::StringValue>) -> Option<TextRange> {
    string.map(|string| string.range)
}

/// 型の、いちばん内側の名前と、外側から順のリストと `!`。書きかけなら `None`。
#[must_use]
pub fn unwrapped(mut ty: &ast::Type) -> Option<(ast::Name, Vec<Wrapper>)> {
    let mut wrappers = Vec::new();
    loop {
        match ty {
            ast::Type::Named(name) => return Some((*name, wrappers)),
            ast::Type::List { item, .. } => {
                wrappers.push(Wrapper::List);
                ty = item.as_ref()?;
            }
            ast::Type::NonNull { item, .. } => {
                wrappers.push(Wrapper::NonNull);
                ty = item;
            }
        }
    }
}

struct Names<'a> {
    tree: &'a Tree,
    known: HashSet<Name>,
}

impl Names<'_> {
    fn share(&mut self, text: &str) -> Name {
        if let Some(known) = self.known.get(text) {
            return known.clone();
        }
        let name = Name::from(text);
        self.known.insert(name.clone());
        name
    }

    fn get(&mut self, name: ast::Name) -> Name {
        let tree = self.tree;
        self.share(tree.text(name))
    }

    fn reference(&mut self, name: ast::Name) -> Reference {
        Reference {
            name: self.get(name),
            range: name.range,
        }
    }

    fn references(&mut self, names: &[ast::Name]) -> Box<[Reference]> {
        names.iter().map(|name| self.reference(*name)).collect()
    }

    fn type_ref(&mut self, ty: Option<&ast::Type>) -> Option<TypeRef> {
        let (name, wrappers) = unwrapped(ty?)?;
        Some(TypeRef {
            name: self.get(name),
            name_range: name.range,
            wrappers: wrappers.into(),
        })
    }

    fn applied(&mut self, nodes: &[ast::Directive], all: &mut HashSet<Name>) -> Box<[Name]> {
        let names = nodes.iter().filter_map(|node| node.name);
        let names: Box<[Name]> = names.map(|name| self.get(name)).collect();
        all.extend(names.iter().cloned());
        names
    }

    fn deprecated(&mut self, nodes: &[ast::Directive]) -> Option<Name> {
        let tree = self.tree;
        let node = nodes.iter().find(|node| {
            node.name
                .is_some_and(|name| tree.text(name) == "deprecated")
        })?;
        let mut arguments = node.arguments.items.iter();
        let reason = arguments.find(|argument| tree.text(argument.name) == "reason");
        Some(match reason.and_then(|reason| reason.value.as_ref()) {
            Some(ast::Value::String(string)) => {
                let reason = tree.string(*string);
                self.share(&reason)
            }
            _ => self.share(""),
        })
    }

    fn is_rewritten(&self, nodes: &[ast::Directive]) -> bool {
        nodes.iter().any(|node| {
            let mut arguments = node.arguments.items.iter();
            let has_type = arguments.any(|argument| self.tree.text(argument.name) == "type");
            node.name
                .is_some_and(|name| rewrites_field(self.tree.text(name), has_type))
        })
    }

    fn inputs(
        &mut self,
        nodes: &[ast::InputValueDefinition],
        applied: &mut HashSet<Name>,
    ) -> Box<[InputSummary]> {
        let inputs = nodes.iter().map(|node| InputSummary {
            name: self.get(node.name),
            name_range: node.name.range,
            description: description(node.description),
            ty: self.type_ref(node.ty.as_ref()),
            default: node.default.as_ref().map(ast::Value::range),
            directives: self.applied(&node.directives, applied),
            deprecated: self.deprecated(&node.directives),
        });
        inputs.collect()
    }

    fn ty(
        &mut self,
        node: &ast::TypeDefinition,
        name: ast::Name,
        applied: &mut HashSet<Name>,
    ) -> TypeSummary {
        let fields = node.fields.iter().map(|field| FieldSummary {
            name: self.get(field.name),
            name_range: field.name.range,
            description: description(field.description),
            arguments: self.inputs(&field.arguments, applied),
            ty: self.type_ref(field.ty.as_ref()),
            directives: self.applied(&field.directives, applied),
            deprecated: self.deprecated(&field.directives),
            is_rewritten: self.is_rewritten(&field.directives),
        });
        let fields = Fields::new(fields.collect());
        let values = node.values.iter().map(|value| ValueSummary {
            name: self.get(value.name),
            name_range: value.name.range,
            description: description(value.description),
            directives: self.applied(&value.directives, applied),
            deprecated: self.deprecated(&value.directives),
        });
        let values = values.collect();
        TypeSummary {
            kind: node.kind,
            is_extension: node.extend.is_some(),
            name: self.get(name),
            name_range: name.range,
            range: node.range,
            description: description(node.description),
            interfaces: self.references(&node.interfaces),
            directives: self.applied(&node.directives, applied),
            fields,
            inputs: self.inputs(&node.inputs, applied),
            values,
            members: self.references(&node.members),
        }
    }

    fn spreads(&mut self, set: Option<&ast::SelectionSet>) -> Box<[Name]> {
        let mut found = Vec::new();
        self.collect_spreads(set, &mut found);
        found.into()
    }

    fn collect_spreads(&mut self, set: Option<&ast::SelectionSet>, found: &mut Vec<Name>) {
        for selection in set.iter().flat_map(|set| &set.selections) {
            match selection {
                ast::Selection::Field(node) => {
                    self.collect_spreads(node.selection_set.as_ref(), found);
                }
                ast::Selection::Inline(node) => {
                    self.collect_spreads(node.selection_set.as_ref(), found);
                }
                ast::Selection::Spread(node) => {
                    if let Some(name) = node.name {
                        let name = self.get(name);
                        if !found.contains(&name) {
                            found.push(name);
                        }
                    }
                }
            }
        }
    }
}

/// 操作とフラグメントの外に、構文の誤りがあるか。
fn hides_declarations(tree: &Tree) -> bool {
    let mut definitions = tree.document.definitions.iter().peekable();
    let mut current = None;
    tree.errors.iter().any(|error| {
        while let Some(next) = definitions.next_if(|next| next.range().start <= error.range.start) {
            current = Some(next);
        }
        !current.is_some_and(Definition::is_query)
    })
}

fn hides_uses(tree: &Tree) -> bool {
    let mut definitions = tree.document.definitions.iter();
    definitions.any(|definition| definition.is_query() && tree.has_holes(definition.range()))
}
