//! 自分自身を含むために、値を作れない input と、終わらない宣言。

use foldhash::HashMap;

use super::checker::Checker;
use super::graph::components;
use crate::index::{TypeEntry, TypeRef};
use crate::locale::localized;
use crate::syntax::ast::*;

/// 既定の値どうしのつながりの数の上限。省いたフィールドの数だけ増えるので、互いに持ち合うと掛け合わさる。
const MAX_LINKS: usize = 1_000_000;

pub fn check(checker: &Checker) {
    if checker
        .types()
        .any(|(node, _)| node.kind == TypeKind::Input)
    {
        unbreakable(checker);
        defaults(checker);
    }
    directives(checker);
}

/// 仕様の「InputObjectHasUnbreakableCycle」。
fn unbreakable(checker: &Checker) {
    let schema = checker.schema;
    // 定義が重なっていれば、どれのことか分からないので、値を作れるものとする。
    let is_single = |entry: &&TypeEntry| {
        entry.has_one_kind() && entry.kind() == TypeKind::Input && entry.definitions().count() == 1
    };
    let inputs: Vec<&TypeEntry> = schema.types().filter(is_single).collect();
    let numbers: HashMap<&str, usize> = inputs
        .iter()
        .enumerate()
        .map(|(number, entry)| (&**entry.name(), number))
        .collect();
    let target = |is_one_of: bool, ty: Option<&TypeRef>| {
        let ty = ty?.view();
        let holds = (is_one_of || ty.is_non_null()) && ty.nullable().item().is_none();
        numbers.get(ty.name).copied().filter(|_| holds)
    };
    // 値を作るのに要る、ほかの input。`@oneOf` なら、そのどれか 1 つでよい。
    let mut edges: Vec<Vec<usize>> = Vec::with_capacity(inputs.len());
    let mut users: Vec<Vec<usize>> = vec![Vec::new(); inputs.len()];
    let mut left: Vec<usize> = Vec::with_capacity(inputs.len());
    let mut finite: Vec<usize> = Vec::new();
    for (number, entry) in inputs.iter().enumerate() {
        let is_one_of = entry.has_directive("oneOf");
        let targets = entry.inputs();
        let targets = targets.filter_map(|(_, input)| target(is_one_of, input.ty.as_ref()));
        let targets: Vec<usize> = targets.collect();
        let count = entry.inputs().count();
        for target in &targets {
            users[*target].push(number);
        }
        let needed = if is_one_of {
            usize::from(targets.len() == count && count > 0)
        } else {
            targets.len()
        };
        if needed == 0 {
            finite.push(number);
        }
        left.push(needed);
        edges.push(targets);
    }
    let mut is_finite = vec![false; inputs.len()];
    while let Some(number) = finite.pop() {
        if std::mem::replace(&mut is_finite[number], true) {
            continue;
        }
        for user in &users[number] {
            left[*user] = left[*user].saturating_sub(1);
            if left[*user] == 0 {
                finite.push(*user);
            }
        }
    }
    if is_finite.iter().all(|is_finite| *is_finite) {
        return;
    }
    let components = components(&edges);
    for (node, name) in checker.types() {
        let Some(own) = numbers.get(name).copied().filter(|own| !is_finite[*own]) else {
            continue;
        };
        let is_one_of = inputs[own].has_directive("oneOf");
        for input in &node.inputs {
            let ty = input.ty.as_ref();
            let ty = ty.and_then(|ty| crate::index::type_ref(checker.tree, ty));
            let Some(target) = target(is_one_of, ty.as_ref()) else {
                continue;
            };
            if components[target] == components[own] && !is_finite[target] {
                let field = checker.tree.text(input.name);
                let message = localized!(
                    checker.locale,
                    "No value of `{name}` can be written, because `{field}` always needs another one",
                    "`{field}` がいつもまた `{name}` を要るので、`{name}` の値を書き終えられない"
                );
                checker.error(input.name.range, "input-cycle", message);
            }
        }
    }
}

/// 仕様の「InputObjectDefaultValueHasCycle」。
///
/// 既定の値の中身は索引にないので、調べるファイルだけで宣言が揃う input を見る。
fn defaults(checker: &Checker) {
    let mut types: HashMap<&str, Vec<&InputValueDefinition>> = HashMap::default();
    for (node, name) in checker.types() {
        let entry = checker.whole(name);
        let is_here = entry.is_some_and(|entry| {
            let mut parts = entry.parts().iter();
            entry.definitions().count() == 1 && parts.all(|part| *part.path == *checker.path)
        });
        if is_here && node.kind == TypeKind::Input {
            types.entry(name).or_default().extend(&node.inputs);
        }
    }
    let type_of = |input: &InputValueDefinition| {
        let name = input.ty.as_ref().and_then(Type::name)?;
        types.get(checker.tree.text(name))
    };
    let mut fields: Vec<&InputValueDefinition> = Vec::new();
    let mut numbers: HashMap<*const InputValueDefinition, usize> = HashMap::default();
    for input in types.values().flatten() {
        if input.default.is_some() && type_of(input).is_some() {
            numbers.insert(*input, fields.len());
            fields.push(input);
        }
    }
    let mut count = 0;
    let edges = fields.iter().map(|input| {
        let mut found = Vec::new();
        let mut left: Vec<(&Value, &Vec<&InputValueDefinition>)> =
            input.default.iter().zip(type_of(input)).collect();
        while let Some((value, inputs)) = left.pop() {
            if count + found.len() > MAX_LINKS {
                return None;
            }
            match value {
                Value::List(list) => left.extend(list.items.iter().map(|item| (item, inputs))),
                Value::Object(object) => {
                    for input in inputs {
                        let name = checker.tree.text(input.name);
                        let mut given = object.fields.iter();
                        match given.find(|field| checker.tree.text(field.name) == name) {
                            Some(field) => left.extend(field.value.iter().zip(type_of(input))),
                            // 書かなければ、そのフィールドの既定の値になる。
                            None => {
                                let input: *const InputValueDefinition = *input;
                                found.extend(numbers.get(&input).copied());
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        count += found.len();
        Some(found)
    });
    // 多すぎれば、調べない。
    let Some(edges) = edges.collect::<Option<Vec<Vec<usize>>>>() else {
        return;
    };
    let components = components(&edges);
    for (own, input) in fields.iter().enumerate() {
        let is_cyclic = edges[own]
            .iter()
            .any(|target| components[*target] == components[own]);
        if let Some(default) = input.default.as_ref().filter(|_| is_cyclic) {
            let message = localized!(
                checker.locale,
                "The default value needs itself, and never ends",
                "既定の値が、また同じ既定の値を要るので、終わらない"
            );
            checker.error(default.range(), "default-cycle", message);
        }
    }
}

/// 自分の宣言の中で、自分を使うディレクティブ。型をたどって戻るものも含む。
fn directives(checker: &Checker) {
    let own = checker.sound().filter_map(|definition| match definition {
        Definition::Directive(node) if node.extend.is_none() => node.name,
        _ => None,
    });
    let own: Vec<Name> = own.collect();
    if own.is_empty() {
        return;
    }
    let schema = checker.schema;
    // ディレクティブには `@` を付けて、型と分ける。
    let mut names: Vec<String> = Vec::new();
    let mut numbers: HashMap<String, usize> = HashMap::default();
    let mut number = |names: &mut Vec<String>, name: String| {
        *numbers.entry(name.clone()).or_insert_with(|| {
            names.push(name);
            names.len() - 1
        })
    };
    for name in &own {
        number(&mut names, format!("@{}", checker.tree.text(*name)));
    }
    let mut edges: Vec<Vec<usize>> = Vec::new();
    while let Some(name) = names.get(edges.len()).cloned() {
        let mut targets: Vec<String> = Vec::new();
        let mut inputs = Vec::new();
        if let Some(name) = name.strip_prefix('@') {
            if let [declared] = schema.directive(name) {
                targets.extend(
                    declared
                        .item
                        .directives
                        .iter()
                        .map(|name| format!("@{name}")),
                );
                inputs.extend(&declared.item.arguments);
            }
        } else if let Some([part]) = schema.ty(&name).map(TypeEntry::parts) {
            targets.extend(part.item.directives.iter().map(|name| format!("@{name}")));
            let values = part.item.values.iter().flat_map(|value| &value.directives);
            targets.extend(values.map(|name| format!("@{name}")));
            inputs.extend(&part.item.inputs);
        }
        for input in inputs {
            targets.extend(input.directives.iter().map(|name| format!("@{name}")));
            targets.extend(input.ty.iter().map(|ty| ty.name.to_string()));
        }
        let targets = targets.into_iter().map(|name| number(&mut names, name));
        let targets = targets.collect();
        edges.push(targets);
    }
    let components = components(&edges);
    for name in own {
        let text = checker.tree.text(name);
        let Some(own) = names.iter().position(|name| name[1..] == *text) else {
            continue;
        };
        let mut targets = edges[own].iter();
        if targets.any(|target| components[*target] == components[own]) {
            let message = localized!(
                checker.locale,
                "`@{text}` is used in its own definition",
                "`@{text}` を、自分の宣言の中で使っている"
            );
            checker.error(name.range, "directive-cycle", message);
        }
    }
}
