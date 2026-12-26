//! カーソルで使える変数。

use super::Request;
use super::marked::Marked;
use crate::index::{TypeView, Wrapper, unwrapped};
use crate::resolve::Slot;
use crate::syntax::Tree;
use crate::syntax::ast::*;
use crate::variables::{Users, is_usage_allowed};

pub struct Variable {
    pub name: String,
    /// 書かれたままの型。
    pub ty: String,
    /// リストと `!` を外した名前。
    ty_name: String,
    wrappers: Vec<Wrapper>,
    /// `null` でない既定の値がある。
    has_default: bool,
}

impl Variable {
    /// 型が書きかけなら `None`。
    fn new(tree: &Tree, node: &VariableDefinition) -> Option<Self> {
        let ty = node.ty.as_ref()?;
        let (ty_name, wrappers) = unwrapped(ty)?;
        let default = node.default.as_ref();
        Some(Self {
            name: tree.text(node.variable.name?).to_owned(),
            ty: ty.range().of(&tree.source).to_owned(),
            ty_name: tree.text(ty_name).to_owned(),
            wrappers,
            has_default: default.is_some_and(|value| !matches!(value, Value::Null(_))),
        })
    }

    /// `slot` に書けるか。
    pub fn is_allowed(&self, slot: &Slot) -> bool {
        let ty = TypeView {
            name: &self.ty_name,
            wrappers: &self.wrappers,
        };
        is_usage_allowed(ty, self.has_default, slot)
    }
}

/// カーソルのある定義で使える変数。名前は重ならない。
///
/// フラグメントでは、それを使う操作の変数。
pub fn variables(request: &Request, marked: &Marked) -> Vec<Variable> {
    let tree = &marked.tree;
    let nodes = tree.document.definitions.iter();
    let mut nodes = nodes.filter(|node| node.range().contains_range(marked.marker));
    let mut found: Vec<Variable> = Vec::new();
    match nodes.next() {
        Some(Definition::Operation(node)) => add(&mut found, tree, node),
        Some(Definition::Fragment(node)) => {
            let Some(name) = node.name else {
                return found;
            };
            let used = Users::of(request.schema).reaching([tree.text(name)]);
            for operation in request.schema.operations() {
                let mut spreads = operation.item.spreads.iter();
                if !spreads.any(|spread| used.contains(&**spread)) {
                    continue;
                }
                let Some(tree) = request.sources.tree(&operation.path) else {
                    continue;
                };
                for definition in &tree.document.definitions {
                    if let Definition::Operation(node) = definition
                        && node.range == operation.item.range
                    {
                        add(&mut found, &tree, node);
                    }
                }
            }
        }
        _ => {}
    }
    found
}

fn add(found: &mut Vec<Variable>, tree: &Tree, node: &Operation) {
    for variable in &node.variables {
        if let Some(variable) = Variable::new(tree, variable)
            && found.iter().all(|known| known.name != variable.name)
        {
            found.push(variable);
        }
    }
}
