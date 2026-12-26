//! 同じ名前の結果になるフィールドを、1 つにまとめられるか。仕様の「Field Selection Merging」。
//!
//! 仕様のとおりに 2 つずつ比べると、数の 2 乗で遅くなる。「同じか」は推移するので、名前ごとの組の中で
//! 代表とだけ比べ、下の選択は組ごとにまとめて 1 度だけ調べる。

use std::path::Path;

use foldhash::{HashMap, HashSet};

use super::Diagnostic;
use super::checker::Checker;
use crate::declarations::Place;
use crate::index::TypeRef;
use crate::locale::localized;
use crate::resolve::{certain_field_type, is_hidden, possible_roots};
use crate::responses::has_same_shape;
use crate::syntax::Tree;
use crate::syntax::ast::*;
use crate::text::TextRange;

/// 1 つのファイルで見るフィールドの、延べの数の上限。悪意のある入力でも終わるようにする。
const LIMIT: usize = 500_000;

/// 比べ方。
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Mode {
    /// 同時に選ばれうるもの。名前と引数も同じでなければならない。
    Same,
    /// 同時には選ばれないもの。結果の形だけが同じならよい。
    Shape,
}

/// まとめて調べる選択の 1 つ。
#[derive(Clone, Copy)]
struct Scope<'a> {
    set: &'a SelectionSet,
    file: File<'a>,
    owner: Option<&'a str>,
    /// `owner` が分からないときの、代わりの印。同じ値の選択には、同じ印が付く。
    unknown: *const SelectionSet,
}

#[derive(Clone, Copy)]
struct File<'a> {
    path: &'a Path,
    tree: &'a Tree,
    /// ほかのファイルなら、調べるファイルの中の、広げた所。
    spread: Option<TextRange>,
}

/// 選ばれたフィールド。
#[derive(Clone, Copy)]
struct Use<'a> {
    node: &'a Field,
    name: &'a str,
    /// 比べるときの名前。
    written: &'a str,
    file: File<'a>,
    parent: Parent<'a>,
    owner: Option<&'a str>,
}

/// 選ばれた所の型。
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Parent<'a> {
    Object(&'a str),
    /// interface か union。どの型とも重なりうる。
    Abstract,
    /// 宣言の見つからない型。同じ名前のものとだけ比べる。
    Missing(&'a str),
    /// 分からない型。同じ値の選択の中だけで比べる。
    Unknown(*const SelectionSet),
}

/// 名前を変えた後とみなして調べるときの、変える所と新しい名前。
#[derive(Clone, Copy)]
pub struct Renaming<'a> {
    pub places: &'a HashMap<&'a Path, HashSet<TextRange>>,
    pub new: &'a str,
}

pub fn check(checker: &Checker) {
    check_renamed(checker, None);
}

pub fn check_renamed<'a>(checker: &Checker<'a>, renaming: Option<Renaming<'a>>) {
    let mut merger = Merger {
        checker,
        renaming,
        left: LIMIT,
        seen: HashSet::default(),
        reported: HashSet::default(),
        queue: Vec::new(),
    };
    let file = File {
        path: checker.path,
        tree: checker.tree,
        spread: None,
    };
    for definition in checker.sound() {
        let (set, owner) = match definition {
            Definition::Operation(node) => {
                let owner = match *possible_roots(checker.schema, node.kind) {
                    [root] => Some(root),
                    _ => None,
                };
                (&node.selection_set, owner)
            }
            Definition::Fragment(node) => {
                let owner = node.type_condition.map(|name| checker.tree.text(name));
                (&node.selection_set, owner)
            }
            _ => continue,
        };
        if let Some(set) = set {
            merger.add(
                Mode::Same,
                vec![Scope {
                    set,
                    file,
                    owner,
                    unknown: set,
                }],
            );
            merger.run();
        }
        if merger.left == 0 {
            return;
        }
    }
}

/// まとめて調べる選択と、広げた所。並びによらず、同じものは 1 度だけ調べる。
type Key = (Mode, Vec<(*const SelectionSet, Option<TextRange>)>);

struct Merger<'c, 'a> {
    checker: &'c Checker<'a>,
    renaming: Option<Renaming<'a>>,
    left: usize,
    seen: HashSet<Key>,
    /// 知らせた組。
    reported: HashSet<(TextRange, *const Field)>,
    queue: Vec<(Mode, Vec<Scope<'a>>)>,
}

impl<'a> Merger<'_, 'a> {
    /// `file` に書かれた `name`。変えるものなら、新しい名前。
    fn written(&self, file: File<'a>, name: Name) -> &'a str {
        let renaming = self.renaming.filter(|renaming| {
            let places = renaming.places.get(file.path);
            places.is_some_and(|places| places.contains(&name.range))
        });
        renaming.map_or_else(|| file.tree.text(name), |renaming| renaming.new)
    }

    fn add(&mut self, mode: Mode, scopes: Vec<Scope<'a>>) {
        if scopes.is_empty() {
            return;
        }
        self.left = self.left.saturating_sub(scopes.len());
        let keys = scopes.iter();
        let mut key: Vec<_> = keys
            .map(|scope| (std::ptr::from_ref(scope.set), scope.file.spread))
            .collect();
        key.sort_unstable();
        key.dedup();
        if self.seen.insert((mode, key)) {
            self.queue.push((mode, scopes));
        }
    }

    fn run(&mut self) {
        while let Some((mode, scopes)) = self.queue.pop() {
            if self.checker.is_cancelled() {
                self.left = 0;
            }
            let Some(groups) = self.collect(&scopes) else {
                self.queue.clear();
                return;
            };
            for uses in groups {
                self.compare(mode, &uses);
            }
        }
    }

    /// 結果の名前ごとの、選ばれたフィールド。フラグメントの中も含む。上限を超えたら `None`。
    fn collect(&mut self, scopes: &[Scope<'a>]) -> Option<Vec<Vec<Use<'a>>>> {
        let checker = self.checker;
        let mut groups: Vec<Vec<Use>> = Vec::new();
        let mut numbers: HashMap<&str, usize> = HashMap::default();
        let mut fields: HashSet<*const Field> = HashSet::default();
        let mut fragments: HashSet<*const Fragment> = HashSet::default();
        // 書かれた順に取り出せるように、逆に積む。
        let mut stack: Vec<(&Selection, Scope)> = Vec::new();
        let push = |stack: &mut Vec<_>, scope: Scope<'a>| {
            let selections = scope.set.selections.iter().rev();
            stack.extend(selections.map(|one| (one, scope)));
        };
        for scope in scopes.iter().rev() {
            push(&mut stack, *scope);
        }
        while let Some((selection, scope)) = stack.pop() {
            let Scope {
                file,
                owner,
                unknown,
                ..
            } = scope;
            self.left = self.left.checked_sub(1)?;
            match selection {
                Selection::Field(node) => {
                    let (Some(name), Some(response)) = (node.name, node.response_name()) else {
                        continue;
                    };
                    if !fields.insert(node) {
                        continue;
                    }
                    let kind = owner.and_then(|owner| checker.kind(owner));
                    let parent = match (owner, kind) {
                        (Some(owner), Some(TypeKind::Object)) => Parent::Object(owner),
                        (Some(_), Some(kind)) if kind.is_composite() => Parent::Abstract,
                        (Some(owner), None) => Parent::Missing(owner),
                        _ => Parent::Unknown(unknown),
                    };
                    let number =
                        *numbers
                            .entry(self.written(file, response))
                            .or_insert_with(|| {
                                groups.push(Vec::new());
                                groups.len() - 1
                            });
                    let is_checked = !is_hidden(&node.directives, file.tree, checker.schema);
                    groups[number].push(Use {
                        node,
                        name: file.tree.text(name),
                        written: self.written(file, name),
                        file,
                        parent,
                        owner: owner.filter(|_| is_checked),
                    });
                }
                Selection::Inline(node) => {
                    let Some(set) = &node.selection_set else {
                        continue;
                    };
                    let condition = node.type_condition.map(|name| file.tree.text(name));
                    let is_same = node.on.is_none();
                    let owner = if is_same { owner } else { condition };
                    let unknown = if is_same { unknown } else { set };
                    push(
                        &mut stack,
                        Scope {
                            set,
                            file,
                            owner,
                            unknown,
                        },
                    );
                }
                Selection::Spread(node) => {
                    let name = node.name;
                    let source =
                        name.and_then(|name| checker.fragment(file.path, file.tree.text(name)));
                    let (Some(name), Some(source)) = (name, source) else {
                        continue;
                    };
                    // `${…}` の所に、引数や別名があるかもしれない。
                    if source.has_holes() {
                        continue;
                    }
                    if !fragments.insert(source.node) {
                        continue;
                    }
                    let Some(set) = &source.node.selection_set else {
                        continue;
                    };
                    let condition = source.node.type_condition;
                    let is_own = source.path == checker.path;
                    let scope = Scope {
                        set,
                        file: File {
                            path: source.path,
                            tree: source.tree,
                            spread: file.spread.or(Some(name.range)).filter(|_| !is_own),
                        },
                        owner: condition.map(|name| source.tree.text(name)),
                        unknown: set,
                    };
                    push(&mut stack, scope);
                }
            }
        }
        Some(groups)
    }

    /// 同じ名前の結果になる `uses` を比べ、下の選択を列に足す。
    fn compare(&mut self, mode: Mode, uses: &[Use<'a>]) {
        if uses.len() == 1 {
            // 形だけの比べ方では、1 つだけのものを調べても、何も見つからない。
            if mode == Mode::Same {
                self.descend(mode, uses.iter());
            }
            return;
        }
        self.compare_shapes(uses);
        if mode == Mode::Shape {
            return self.descend(mode, uses.iter());
        }
        let mut shared: Vec<Use> = Vec::new();
        let mut buckets: Vec<(Parent, Vec<Use>)> = Vec::new();
        let mut numbers: HashMap<Parent, usize> = HashMap::default();
        for one in uses {
            if one.parent == Parent::Abstract {
                shared.push(*one);
                continue;
            }
            let number = *numbers.entry(one.parent).or_insert_with(|| {
                buckets.push((one.parent, Vec::new()));
                buckets.len() - 1
            });
            buckets[number].1.push(*one);
        }
        let shared = self.same(None, shared);
        let is_split = buckets.len() > 1 || (buckets.len() == 1 && !shared.is_empty());
        let mut is_shared_seen = false;
        for (parent, bucket) in buckets {
            // 分からない型は、interface と重なるとも言えない。
            let with_shared = matches!(parent, Parent::Object(_)) && !shared.is_empty();
            let first = shared.first().filter(|_| with_shared).copied();
            let bucket = self.same(first, bucket);
            if with_shared {
                is_shared_seen = true;
                self.descend(mode, shared.iter().chain(&bucket));
            } else {
                self.descend(mode, bucket.iter());
            }
        }
        if !is_shared_seen {
            self.descend(mode, shared.iter());
        }
        if is_split {
            self.descend(Mode::Shape, uses.iter());
        }
    }

    /// `uses` のうち、`first`（なければ初めのもの）と名前も引数も同じもの。違うものは知らせる。
    fn same(&mut self, first: Option<Use<'a>>, uses: Vec<Use<'a>>) -> Vec<Use<'a>> {
        let Some(first) = first.or_else(|| uses.first().copied()) else {
            return uses;
        };
        if uses.len() == 1 && std::ptr::eq(uses[0].node, first.node) {
            return uses;
        }
        let expected = arguments(&first);
        let mut same = Vec::with_capacity(uses.len());
        for one in uses {
            if one.written != first.written {
                self.report(&first, &one, |locale, response| {
                    let (a, b) = (first.name, one.name);
                    localized!(
                        locale,
                        "Both `{a}` and `{b}` are returned as `{response}`. Give one of them an alias",
                        "`{a}` と `{b}` が、どちらも `{response}` という名前の結果になる。別名を付ける"
                    )
                });
            } else if !std::ptr::eq(one.node, first.node) && arguments(&one) != expected {
                self.report(&first, &one, |locale, response| {
                    localized!(
                        locale,
                        "`{response}` is selected twice with different arguments. Give one of them an alias",
                        "`{response}` を、違う引数で 2 度選んでいる。別名を付ける"
                    )
                });
            } else {
                same.push(one);
                continue;
            }
            // まとめられなくても、中は調べる。
            self.descend(Mode::Same, [one].iter());
        }
        same
    }

    /// 結果の形が、どれも同じか。
    fn compare_shapes(&mut self, uses: &[Use<'a>]) {
        let mut first: Option<(&Use, &TypeRef, bool)> = None;
        for one in uses {
            let Some((ty, is_leaf)) = self.shape(one) else {
                continue;
            };
            let Some((other, expected, is_expected_leaf)) = first else {
                first = Some((one, ty, is_leaf));
                continue;
            };
            let is_same = has_same_shape((ty, is_leaf), (expected, is_expected_leaf));
            if !is_same {
                self.report(other, one, |locale, response| {
                    localized!(
                        locale,
                        "`{response}` is returned as both `{expected}` and `{ty}`. Give one of them an alias",
                        "`{response}` の結果の型が、`{expected}` と `{ty}` で食い違う。別名を付ける"
                    )
                });
            }
        }
    }

    /// 結果の型と、選択のできない型か。分からなければ `None`。
    fn shape(&self, one: &Use<'a>) -> Option<(&'a TypeRef, bool)> {
        let checker = self.checker;
        let schema = checker.schema;
        let owner = one.owner?;
        let name = certain_field_type(schema, owner, one.name)?;
        let mut types = schema
            .fields_named(owner, one.name)
            .filter_map(|(_, field)| field.ty.as_ref());
        let first = types.next()?;
        if !types.all(|ty| ty.is_same(first)) {
            return None;
        }
        Some((first, !checker.kind(name)?.is_composite()))
    }

    fn descend<'u>(&mut self, mode: Mode, uses: impl Iterator<Item = &'u Use<'a>>)
    where
        'a: 'u,
    {
        let schema = self.checker.schema;
        let mut first = None;
        let scopes = uses.filter_map(|one| {
            let set = one.node.selection_set.as_ref()?;
            let owner = one.owner;
            Some(Scope {
                set,
                file: one.file,
                owner: owner.and_then(|owner| certain_field_type(schema, owner, one.name)),
                unknown: *first.get_or_insert(std::ptr::from_ref(set)),
            })
        });
        let scopes = scopes.collect();
        self.add(mode, scopes);
    }

    fn report(
        &mut self,
        a: &Use<'a>,
        b: &Use<'a>,
        message: impl FnOnce(crate::locale::Locale, &str) -> String,
    ) {
        // 同じ所で広げたフラグメントの中どうしなら、そのファイルの誤り。
        if a.file.spread.is_some() && a.file.spread == b.file.spread {
            return;
        }
        let place = |one: &Use| {
            let start = one.node.response_name().map(|name| name.range);
            let end = one.node.name.map(|name| name.range);
            start.unwrap_or_default().cover(end.unwrap_or_default())
        };
        // 調べるファイルに書かれた方に、なければ後で広げた方に出す。
        let (one, other) = match (a.file.spread, b.file.spread) {
            (None, None) if place(a) > place(b) => (a, b),
            (None, Some(_)) => (a, b),
            (Some(first), Some(second)) if first > second => (a, b),
            _ => (b, a),
        };
        let range = one.file.spread.unwrap_or_else(|| place(one));
        if !self.reported.insert((range, other.node)) {
            return;
        }
        let checker = self.checker;
        let response = one
            .node
            .response_name()
            .map(|name| one.file.tree.text(name));
        let message = message(checker.locale, response.unwrap_or_default());
        let place = Place {
            path: other.file.path.into(),
            range: place(other),
        };
        let related = localized!(checker.locale, "The other field", "もう片方");
        checker
            .add(Diagnostic::error(range, "conflicting-fields", message).related(place, related));
    }
}

/// 引数を、順と書き方によらず比べられる形にしたもの。
fn arguments(one: &Use) -> String {
    let mut text = String::new();
    write_fields(one.file.tree, &one.node.arguments.items, &mut text);
    text
}

fn write_fields(tree: &Tree, fields: &[Argument], text: &mut String) {
    let mut fields: Vec<(&str, &Argument)> = fields
        .iter()
        .map(|field| (tree.text(field.name), field))
        .collect();
    fields.sort_by_key(|(name, _)| *name);
    for (name, field) in fields {
        text.push_str(name);
        text.push(':');
        if let Some(value) = &field.value {
            write_value(tree, value, text);
        }
        text.push(',');
    }
}

fn write_value(tree: &Tree, value: &Value, text: &mut String) {
    match value {
        Value::String(string) => {
            text.push_str(&format!("{:?}", tree.string(*string)));
        }
        Value::List(list) => {
            text.push('[');
            for item in &list.items {
                write_value(tree, item, text);
                text.push(',');
            }
            text.push(']');
        }
        Value::Object(object) => {
            text.push('{');
            write_fields(tree, &object.fields, text);
            text.push('}');
        }
        // `$` と名前の間には、空白を書ける。
        Value::Variable(variable) => {
            text.push('$');
            text.push_str(variable.name.map_or("", |name| tree.text(name)));
        }
        value => text.push_str(value.range().of(&tree.source)),
    }
}
