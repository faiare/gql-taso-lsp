//! 変数の宣言と使用。
//!
//! フラグメントの中の変数は、それを使う操作で決まる。操作の側から、フラグメントの中までたどって調べる。
//! 使う操作がほかのファイルにだけあるフラグメントは、どの操作でも誤りになるときだけ、フラグメントの側に出す。

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use foldhash::{HashMap, HashSet};

use super::checker::{Checker, Source, judged};
use super::typed::{Expected, Position, Site, merged, visit, visit_fragment};
use super::{Diagnostic, Inserted, Repair, Tag};
use crate::declarations::Place;
use crate::frameworks::is_implicit_type;
use crate::index::{Schema, TypeRef, TypeView, Wrapper, type_ref};
use crate::locale::localized;
use crate::syntax::Tree;
use crate::syntax::ast::*;
use crate::text::TextRange;

/// たどるフラグメントの数の上限。互いに広げ合う多くの操作とフラグメントでも、終わるようにする。
const LIMIT: usize = 2_000_000;

pub fn check(checker: &Checker) {
    let usages = Usages {
        checker,
        known: RefCell::default(),
    };
    let mut undefined: HashSet<TextRange> = HashSet::default();
    let mut left = LIMIT;
    for node in checker.operations() {
        check_definitions(checker, node);
        if left == 0 || checker.is_cancelled() {
            return;
        }
        check_operation(&usages, node, &mut undefined, &mut left);
    }
    check_fragments(&usages, &undefined);
}

fn check_definitions(checker: &Checker, node: &Operation) {
    let names = node.variables.iter().filter_map(|one| one.variable.name);
    checker.duplicates(names, "duplicate-variable", |name| {
        localized!(
            checker.locale,
            "The variable `${name}` is defined twice",
            "変数 `${name}` を 2 度宣言している"
        )
    });
    for variable in &node.variables {
        let Some(ty) = &variable.ty else {
            continue;
        };
        let Some(name) = ty.name().map(|name| checker.tree.text(name)) else {
            continue;
        };
        if let Some(kind) = checker.kind(name)
            && !kind.is_input()
        {
            let kind = kind.keyword();
            let message = localized!(
                checker.locale,
                "A variable cannot be of `{name}`, which is a {kind}",
                "`{name}` は {kind} なので、変数の型にできない"
            );
            checker.error(ty.range(), "invalid-variable-type", message);
        }
    }
}

/// 変数の書かれた所。
struct Usage<'a> {
    variable: Variable,
    name: &'a str,
    /// 求められる型。分からなければ空。
    expected: Vec<Expected<'a>>,
}

/// 1 つの定義の中だけの、変数とフラグメント。
#[derive(Default)]
struct Uses<'a> {
    variables: Vec<Usage<'a>>,
    spreads: Vec<Name>,
    /// 変数を自分で宣言する Relay のフラグメント（`@argumentDefinitions`）か。
    has_own_variables: bool,
}

struct Usages<'c, 'a> {
    checker: &'c Checker<'a>,
    known: RefCell<HashMap<*const Fragment, Rc<Uses<'a>>>>,
}

impl<'a> Usages<'_, 'a> {
    fn of_fragment(&self, source: Source<'a>) -> Rc<Uses<'a>> {
        let key: *const Fragment = source.node;
        if let Some(uses) = self.known.borrow().get(&key) {
            return uses.clone();
        }
        let mut uses = Uses::default();
        visit_fragment(source.tree, self.checker.schema, source.node, &mut |site| {
            uses.add(self.checker, source.tree, &site);
        });
        uses.has_own_variables = source.node.directives.iter().any(|directive| {
            let name = directive.name.map(|name| source.tree.text(name));
            name == Some("argumentDefinitions")
        });
        let uses = Rc::new(uses);
        self.known.borrow_mut().insert(key, uses.clone());
        uses
    }
}

impl<'a> Uses<'a> {
    fn add(&mut self, checker: &Checker<'a>, tree: &'a Tree, site: &Site<'a>) {
        match site {
            Site::Value(Position { value, expected }) => {
                collect(checker, tree, value, expected.clone(), &mut self.variables);
            }
            Site::Spread { node, .. } => self.spreads.extend(node.name),
            _ => {}
        }
    }
}

/// `value` の中の変数と、それぞれに求められる型。
fn collect<'a>(
    checker: &Checker<'a>,
    tree: &'a Tree,
    value: &'a Value,
    expected: Vec<Expected<'a>>,
    found: &mut Vec<Usage<'a>>,
) {
    match value {
        Value::Variable(variable) => {
            if let Some(name) = variable.name {
                found.push(Usage {
                    variable: *variable,
                    name: tree.text(name),
                    expected,
                });
            }
        }
        Value::List(list) => {
            let items = expected
                .iter()
                .map(|one| Some(Expected::plain(one.ty.nullable().item()?)));
            let items = merged(items);
            for item in &list.items {
                collect(checker, tree, item, items.clone(), found);
            }
        }
        Value::Object(object) => {
            // 1 つの値は、それだけのリストとして読まれるので、リストは外して考える。
            let mut owners: Vec<&str> = expected.iter().map(|one| one.ty.name).collect();
            owners.dedup();
            for field in &object.fields {
                let Some(value) = &field.value else {
                    continue;
                };
                let expected = match *owners {
                    [owner] => input_field(checker, owner, tree.text(field.name)),
                    _ => Vec::new(),
                };
                collect(checker, tree, value, expected, found);
            }
        }
        _ => {}
    }
}

fn input_field<'a>(checker: &Checker<'a>, owner: &str, name: &str) -> Vec<Expected<'a>> {
    let entry = checker.whole(owner);
    let Some(entry) = entry.filter(|entry| entry.kind() == TypeKind::Input) else {
        return Vec::new();
    };
    let in_one_of = entry.has_directive("oneOf");
    let inputs = entry.inputs().filter(|(_, input)| *input.name == *name);
    merged(inputs.map(|(_, input)| {
        Some(Expected {
            ty: input.ty.as_ref()?.view(),
            has_default: input.default.is_some(),
            in_one_of,
        })
    }))
}

fn check_operation<'a>(
    usages: &Usages<'_, 'a>,
    node: &'a Operation,
    undefined: &mut HashSet<TextRange>,
    left: &mut usize,
) {
    let checker = usages.checker;
    let variables = Variables::of(checker.tree, node);
    let label = match node.name {
        Some(name) => {
            let name = checker.tree.text(name);
            localized!(checker.locale, "the operation `{name}`", "操作 `{name}` ")
        }
        None => localized!(checker.locale, "this operation", "この操作"),
    };
    let mut own = Uses::default();
    let whole = checker.sound().find(|definition| {
        matches!(definition, Definition::Operation(other) if std::ptr::eq(other, node))
    });
    if let Some(definition) = whole {
        visit(checker.tree, checker.schema, definition, &mut |site| {
            own.add(checker, checker.tree, &site);
        });
    }
    let mut used: HashSet<&str> = HashSet::default();
    let mut visited: HashSet<*const Fragment> = HashSet::default();
    let mut is_complete = true;
    // 中を調べるものと、その書かれたファイル。ほかのファイルなら、調べるファイルの中の、広げた所。
    let mut queue: Vec<(Rc<Uses>, &Path, Option<TextRange>)> =
        vec![(Rc::new(own), checker.path, None)];
    while let Some((uses, path, spread)) = queue.pop() {
        for usage in &uses.variables {
            used.insert(usage.name);
            if uses.has_own_variables {
                continue;
            }
            let range = spread.unwrap_or(usage.variable.range);
            // ほかのファイルの中なら、使っている所を添える。
            let related = |diagnostic: Diagnostic| {
                if spread.is_none() {
                    return diagnostic;
                }
                let place = Place {
                    path: path.into(),
                    range: usage.variable.range,
                };
                let message = localized!(checker.locale, "Used here", "使っている所");
                diagnostic.related(place, message)
            };
            let name = usage.name;
            match variables.verdict(checker.schema, usage) {
                Verdict::Allowed => {}
                Verdict::Undefined => {
                    undefined.insert(range);
                    let names = variables.0.iter().map(|(name, _)| *name);
                    let (hint, names) = checker.suggest(name, names);
                    let message = localized!(
                        checker.locale,
                        "The variable `${name}` is not defined by {label}",
                        "変数 `${name}` が、{label}で宣言されていない"
                    );
                    let names: Vec<_> = names.iter().map(|name| format!("${name}")).collect();
                    let can_replace = spread.is_none() && !names.is_empty();
                    let repair = can_replace.then_some(Repair::Replace(names));
                    let diagnostic =
                        Diagnostic::error(range, "undefined-variable", message + &hint);
                    checker.add(related(diagnostic).repaired(repair));
                }
                Verdict::Mismatched(definition) => {
                    let diagnostic = mismatched(checker, usage, &definition.ty, range).related(
                        checker.here(definition.node.range),
                        localized!(checker.locale, "Defined here", "変数の宣言"),
                    );
                    let repair = definition.repair(checker.schema, usage);
                    checker.add(related(diagnostic).repaired(repair));
                }
            }
        }
        for name in &uses.spreads {
            let tree = match spread {
                None => checker.tree,
                Some(_) => match checker.tree_of(path) {
                    Some(tree) => tree,
                    None => continue,
                },
            };
            let Some(source) = checker.fragment(path, tree.text(*name)) else {
                is_complete = false;
                continue;
            };
            if !visited.insert(source.node) {
                continue;
            }
            *left = left.saturating_sub(1);
            if *left == 0 {
                return;
            }
            let is_own = source.path == checker.path;
            let spread = if is_own {
                None
            } else {
                spread.or(Some(name.range))
            };
            queue.push((usages.of_fragment(source), source.path, spread));
        }
    }
    if !is_complete {
        return;
    }
    for (name, definition) in &variables.0 {
        if !used.contains(name) {
            let message = localized!(
                checker.locale,
                "The variable `${name}` is never used in {label}",
                "変数 `${name}` は、{label}で使われていない"
            );
            let diagnostic = Diagnostic {
                tag: Some(Tag::Unnecessary),
                ..Diagnostic::error(definition.node.variable.range, "unused-variable", message)
            };
            let repair = Repair::RemoveVariable((*name).to_owned());
            checker.add(diagnostic.repaired(Some(repair)));
        }
    }
}

fn mismatched(checker: &Checker, usage: &Usage, ty: &TypeRef, range: TextRange) -> Diagnostic {
    let name = usage.name;
    let expected = usage.expected[0];
    let message = if expected.in_one_of && !expected.ty.is_non_null() {
        localized!(
            checker.locale,
            "`${name}` of type `{ty}` must not be null here, in an input with `@oneOf`",
            "`@oneOf` の input に渡す `${name}` の型 `{ty}` には、`!` が要る"
        )
    } else {
        let expected = expected.ty;
        localized!(
            checker.locale,
            "`${name}` of type `{ty}` cannot be used where `{expected}` is expected",
            "`{expected}` の所に、`{ty}` の変数 `${name}` は使えない"
        )
    };
    Diagnostic::error(range, "mismatched-variable", message)
}

/// 操作の宣言した変数。
struct Defined<'a> {
    node: &'a VariableDefinition,
    ty: TypeRef,
    /// `null` でない既定の値があるか。
    has_default: bool,
}

struct Variables<'a>(Vec<(&'a str, Defined<'a>)>);

enum Verdict<'v, 'a> {
    /// 正しいか、分からない。
    Allowed,
    Undefined,
    Mismatched(&'v Defined<'a>),
}

impl<'a> Variables<'a> {
    fn of(tree: &'a Tree, node: &'a Operation) -> Self {
        let mut found: Vec<(&str, Defined)> = Vec::new();
        for node in &node.variables {
            let Some(name) = node.variable.name.map(|name| tree.text(name)) else {
                continue;
            };
            let Some(ty) = node.ty.as_ref().and_then(|ty| type_ref(tree, ty)) else {
                continue;
            };
            let default = node.default.as_ref();
            let defined = Defined {
                node,
                ty,
                has_default: default.is_some_and(|value| !matches!(value, Value::Null(_))),
            };
            found.push((name, defined));
        }
        Self(found)
    }

    fn verdict(&self, schema: &Schema, usage: &Usage) -> Verdict<'_, 'a> {
        let mut named = self.0.iter().filter(|(name, _)| *name == usage.name);
        let Some((_, first)) = named.next() else {
            return Verdict::Undefined;
        };
        // 2 度宣言していれば、どちらのことか分からない。
        if named.next().is_some() || usage.expected.is_empty() {
            return Verdict::Allowed;
        }
        let is_wrong =
            |expected: &Expected| !is_allowed(schema, first.ty.view(), first.has_default, expected);
        if usage.expected.iter().all(is_wrong) {
            Verdict::Mismatched(first)
        } else {
            Verdict::Allowed
        }
    }
}

impl Defined<'_> {
    /// `!` を足すだけで正しくなるなら、足す。
    fn repair(&self, schema: &Schema, usage: &Usage) -> Option<Repair> {
        if self.ty.is_non_null() || matches!(self.node.default, Some(Value::Null(_))) {
            return None;
        }
        let wrappers = [&[Wrapper::NonNull], &*self.ty.wrappers].concat();
        let ty = TypeView {
            name: &self.ty.name,
            wrappers: &wrappers,
        };
        let is_right = |expected: &Expected| is_allowed(schema, ty, self.has_default, expected);
        usage.expected.iter().any(is_right).then(|| Repair::Insert {
            at: self.node.ty.as_ref().map_or(0, |ty| ty.range().end),
            text: "!".into(),
            what: Inserted::NonNull,
        })
    }
}

/// 仕様の「IsVariableUsageAllowed」。
fn is_allowed(schema: &Schema, ty: TypeView, has_default: bool, expected: &Expected) -> bool {
    // 宣言のない型は、ほかの規則が知らせる。書き換えられる型は、比べられない。
    let is_known = |name| schema.ty(name).is_some() && !is_implicit_type(name);
    if !is_known(ty.name) || !is_known(expected.ty.name) {
        return true;
    }
    let needs_value = expected.ty.is_non_null() || expected.in_one_of;
    if needs_value && !ty.is_non_null() {
        return (has_default || expected.has_default) && is_compatible(ty, expected.ty.nullable());
    }
    is_compatible(ty, expected.ty)
}

/// 仕様の「AreTypesCompatible」。
fn is_compatible(ty: TypeView, expected: TypeView) -> bool {
    if expected.is_non_null() && !ty.is_non_null() {
        return false;
    }
    let (ty, expected) = (ty.nullable(), expected.nullable());
    match (ty.item(), expected.item()) {
        (Some(ty), Some(expected)) => is_compatible(ty, expected),
        (None, None) => ty.name == expected.name,
        _ => false,
    }
}

/// 使う操作が、ほかのファイルにだけあるフラグメント。
fn check_fragments(usages: &Usages, undefined: &HashSet<TextRange>) {
    let checker = usages.checker;
    let schema = checker.schema;
    // 名前ごとの、それを直接に広げるフラグメント。
    let mut users: Option<HashMap<&str, Vec<&str>>> = None;
    let mut files: HashMap<Arc<Path>, Option<Arc<Tree>>> = HashMap::default();
    for node in checker.own_fragments() {
        let Some(name) = node.name.map(|name| checker.tree.text(name)) else {
            continue;
        };
        // 同じ名前のものがほかにもあれば、どちらを使っているか分からない。
        let Some(source) = checker.fragment(checker.path, name) else {
            continue;
        };
        if schema.fragment(name).len() != 1 {
            continue;
        }
        let uses = usages.of_fragment(source);
        if uses.variables.is_empty() || uses.has_own_variables {
            continue;
        }
        let users = users.get_or_insert_with(|| {
            let mut users: HashMap<&str, Vec<&str>> = HashMap::default();
            for one in schema.fragments().flatten() {
                for spread in &one.item.spreads {
                    users.entry(spread).or_default().push(&one.item.name);
                }
            }
            users
        });
        let mut reaching: HashSet<&str> = HashSet::from_iter([name]);
        let mut left = vec![name];
        while let Some(name) = left.pop() {
            for user in users.get(name).into_iter().flatten() {
                if reaching.insert(user) {
                    left.push(user);
                }
            }
        }
        // どの操作でも誤りになるものを残していく。
        let mut wrong: Vec<(&Usage, bool, Option<TypeRef>)> =
            uses.variables.iter().map(|one| (one, true, None)).collect();
        let mut names = Vec::new();
        let operations = schema.operations().iter();
        for operation in operations.filter(|one| {
            let mut spreads = one.item.spreads.iter();
            spreads.any(|name| reaching.contains(&**name))
        }) {
            if checker.is_cancelled() {
                return;
            }
            let own = *operation.path == *checker.path;
            let tree = if own {
                Some(checker.tree)
            } else {
                let tree = files.entry(operation.path.clone());
                let tree = tree.or_insert_with(|| checker.sources.tree(&operation.path));
                tree.as_deref()
            };
            let definition = tree.and_then(|tree| {
                let all = judged(tree).into_iter();
                let mut all = all.filter(|(_, is_sound)| *is_sound);
                let range = operation.item.range;
                all.find_map(|(definition, _)| match definition {
                    Definition::Operation(node) if node.range == range => Some((tree, node)),
                    _ => None,
                })
            });
            // 読めないか、書きかけなら、分からない。
            let Some((tree, node)) = definition else {
                wrong.clear();
                break;
            };
            let variables = Variables::of(tree, node);
            wrong.retain_mut(|(usage, is_undefined, ty)| {
                match variables.verdict(schema, usage) {
                    Verdict::Allowed => return false,
                    Verdict::Undefined => {}
                    Verdict::Mismatched(definition) => {
                        *is_undefined = false;
                        ty.get_or_insert_with(|| definition.ty.clone());
                    }
                }
                true
            });
            if wrong.is_empty() {
                break;
            }
            names.push(&operation.item.name);
        }
        if names.is_empty() {
            continue;
        }
        let shown = names.iter().filter_map(|name| name.as_ref()).take(3);
        let shown: Vec<_> = shown.map(|name| format!("`{}`", name.name)).collect();
        let shown = shown.join(&localized!(checker.locale, ", ", "・"));
        for (usage, is_undefined, ty) in wrong {
            let range = usage.variable.range;
            if undefined.contains(&range) {
                continue;
            }
            let name = usage.name;
            match ty {
                None if is_undefined => {
                    let message = localized!(
                        checker.locale,
                        "The variable `${name}` is not defined by any operation that uses this fragment ({shown})",
                        "変数 `${name}` が、このフラグメントを使うどの操作（{shown}）でも宣言されていない"
                    );
                    checker.error(range, "undefined-variable", message);
                }
                Some(ty) => checker.add(mismatched(checker, usage, &ty, range)),
                None => {}
            }
        }
    }
}
