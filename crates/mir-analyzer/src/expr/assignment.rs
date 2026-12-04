use super::helpers::{
    definite_key_state, extract_simple_var, extract_string_from_expr, infer_arithmetic, infer_div,
    infer_int_range_arithmetic, is_non_empty_when_concat, is_property_type_coercion,
    literal_array_key_of_kind, partial_property_assignment, property_assign_compatible,
    type_refs_any_template, widen_array_as_list, widen_array_with_value_and_key, DefiniteKeyState,
};
use super::ExpressionAnalyzer;
use crate::ast_ext::ByteStringExt as _;
use crate::ast_ext::NameBareExt as _;
use crate::ast_ext::NameResolveExt as _;
use crate::db::MirDatabase;
use crate::flow_state::FlowState;
use crate::taint::Taint;
use mir_issues::{IssueKind, Severity};
use mir_types::{Atomic, Type};
use php_ast::ast::{AssignOp, BinaryOp};
use php_ast::owned::{AssignExpr, Expr, ExprKind};
use php_ast::Span;
use rustc_hash::{FxHashMap, FxHashSet};

/// Taint every plain-variable leaf of a (possibly nested) array-destructuring
/// target — `[$a, $b] = $tainted;`, `['x' => $a, 'y' => [$b, $c]] = $tainted;`
/// — a element that's itself a nested `Array` recurses; a `PropertyAccess`/
/// `ArrayAccess` element (`[$obj->prop] = $tainted;`) is conservatively
/// skipped, matching how the plain-assignment case only taints a bare
/// variable or property, never an arbitrary nested write target.
pub(crate) fn taint_destructured_targets(
    target: &Expr,
    ctx: &mut FlowState,
    taint: Taint,
    parts: Taint,
) {
    taint_destructured_keys(target, ctx, taint, parts, None);
}

/// [`taint_destructured_targets`], where `keys` gives each element's own taint.
pub(crate) fn taint_destructured_keys(
    target: &Expr,
    ctx: &mut FlowState,
    whole: Taint,
    parts: Taint,
    keys: Option<&crate::flow_state::KeyTaint>,
) {
    let ExprKind::Array(elements) = &target.kind else {
        return;
    };
    let mut next_index = 0i64;
    for elem in elements.iter() {
        let key = match &elem.key {
            None => {
                next_index += 1;
                Some(mir_types::Name::new(&(next_index - 1).to_string()))
            }
            Some(key) => literal_key_name(Some(key)),
        };
        let taint = match (keys, key) {
            (Some(keys), Some(key)) => keys.get(key),
            _ => whole,
        };
        match &elem.value().kind {
            ExprKind::Variable(name) => {
                ctx.clear_prop_taints(name);
                if elem.is_by_ref() {
                    ctx.unbind_ref(name);
                }
                if !taint.is_empty() {
                    ctx.taint_var_with_parts(name.as_ref(), taint, parts);
                }
            }
            ExprKind::Array(_) => taint_destructured_keys(elem.value(), ctx, taint, parts, None),
            _ => {}
        }
    }
}

/// The slot of a parameter that `$param ??= ...`, or `$param = ...` on a path that proved it null,
/// writes while it still holds its argument.
fn null_default_param(name: &str, op: AssignOp, ctx: &FlowState) -> Option<usize> {
    let sym = mir_types::Name::from(name.trim_start_matches('$'));
    let param = ctx.param_slots.iter().position(|p| *p == sym)?;
    let fills_null = match op {
        AssignOp::Coalesce => true,
        AssignOp::Assign => crate::taint::is_null_only(&ctx.get_var(name)),
        _ => false,
    };
    (fills_null && !ctx.written_after_declaration(name)).then_some(param)
}

/// Whether `target ??= ...` provably evaluates its right-hand side: the target is an undefined or
/// null-only variable, or a literal offset the array's shape proves absent.
fn coalesce_rhs_always_runs(target: &Expr, ctx: &FlowState) -> bool {
    if let Some(name) = extract_simple_var(target) {
        return !ctx.var_is_defined(name) || crate::taint::is_null_only(&ctx.get_var(name));
    }
    let ExprKind::ArrayAccess(aa) = &target.kind else {
        return false;
    };
    let (ExprKind::Variable(name), Some(idx)) = (&aa.array.kind, aa.index.as_ref()) else {
        return false;
    };
    literal_array_key_of_kind(&idx.kind).is_some_and(|key| {
        matches!(
            definite_key_state(&ctx.get_var(name), &key),
            Some(DefiniteKeyState::Absent)
        )
    })
}

/// Resolve a `self::$prop`/`static::$prop`/`parent::$prop`/`Foo::$prop`
/// static-property target to its owning FQCN + bare property name — shared
/// resolution logic reused by every write/taint call site below. Resolves a
/// variable class-string receiver (`$cls::$prop`, where `$cls` holds a
/// `class-string<Foo>`-typed value) as well as a literal class name.
pub(crate) fn resolve_static_prop_target(
    spa: &php_ast::owned::StaticAccessExpr,
    ctx: &FlowState,
    db: &dyn MirDatabase,
    file: &str,
) -> Option<(std::sync::Arc<str>, String)> {
    let fqcn = match &spa.class.kind {
        ExprKind::Name(_) => {
            let resolved = spa
                .class
                .kind
                .resolve_name_ref(db, file)
                .unwrap_or_default();
            match resolved.as_str() {
                "self" | "static" => ctx.self_fqcn.clone().or_else(|| ctx.static_fqcn.clone()),
                "parent" => ctx.parent_fqcn.clone(),
                s => Some(std::sync::Arc::from(s)),
            }?
        }
        ExprKind::Variable(name) => ctx
            .get_var(name)
            .types
            .iter()
            .find_map(|atomic| ctx.class_string_target(atomic).map(std::sync::Arc::from))?,
        _ => return None,
    };
    let prop_name = match &spa.member.kind {
        ExprKind::Variable(name) | ExprKind::Identifier(name) => {
            Some(name.trim_start_matches('$').to_string())
        }
        _ => None,
    }?;
    Some((fqcn, prop_name))
}

/// Whether a compound-assignment target's CURRENT value (before the
/// operation) is already tainted — used to implement "sticky" taint
/// (tainted afterwards if either the old value or the new RHS was), the
/// same semantics `.=` already applies to a bare variable, but generalized
/// to every trackable target shape for the arithmetic/`??=` arms below.
fn current_target_taint(target: &Expr, ctx: &FlowState, db: &dyn MirDatabase, file: &str) -> Taint {
    match &target.kind {
        ExprKind::Variable(name) => ctx.var_taint(name),
        ExprKind::PropertyAccess(pa) => match &pa.object.kind {
            ExprKind::Variable(obj_var) => extract_string_from_expr(&pa.property)
                .map_or(Taint::NONE, |prop| {
                    ctx.prop_taint(obj_var.trim_start_matches('$'), &prop)
                }),
            _ => Taint::NONE,
        },
        ExprKind::StaticPropertyAccess(spa) => resolve_static_prop_target(spa, ctx, db, file)
            .map_or(Taint::NONE, |(fqcn, prop)| {
                ctx.static_prop_taint(&fqcn, &prop)
            }),
        _ => Taint::NONE,
    }
}

/// `$arr['k'] = $tainted;` / `$arr['k'] .= $tainted;` / `$arr['k'] += $tainted;`
/// taints the whole container at the same coarse, whole-container
/// granularity the Array-literal taint check already uses for any tainted
/// element — but every one of the three array-element-write taint arms
/// below only ever matched a plain-variable base, silently dropping taint
/// for a property or static-property base (`$this->items['id'] =
/// $tainted;`, `self::$items['id'] = $tainted;`), even though the READ
/// side already supports both.
fn taint_array_write_base(
    base: &Expr,
    ctx: &mut FlowState,
    db: &dyn MirDatabase,
    file: &str,
    taint: Taint,
) {
    if taint.is_empty() {
        return;
    }
    match &base.kind {
        ExprKind::Variable(name) => ctx.taint_var(name, taint),
        ExprKind::PropertyAccess(pa) => match &pa.object.kind {
            ExprKind::Variable(obj_var) => {
                if let Some(prop_name) = extract_string_from_expr(&pa.property) {
                    ctx.taint_prop(obj_var.trim_start_matches('$'), &prop_name, taint);
                }
            }
            _ => taint_array_write_base(&pa.object, ctx, db, file, taint),
        },
        // A write somewhere under `$a['k']` changes only what `'k'` holds.
        ExprKind::ArrayAccess(aa) => match (&aa.array.kind, literal_key_name(aa.index.as_ref())) {
            (ExprKind::Variable(name), Some(key)) => {
                ctx.write_key_taint(name, Some(key), taint, false);
            }
            _ => taint_array_write_base(&aa.array, ctx, db, file, taint),
        },
        ExprKind::StaticPropertyAccess(spa) => {
            if let Some((fqcn, prop_name)) = resolve_static_prop_target(spa, ctx, db, file) {
                ctx.taint_static_prop(&fqcn, &prop_name, taint);
            }
        }
        _ => {}
    }
}

/// The class of the object a stored value is, `None` for a non-object, `"*"` when unknown.
fn value_class(ty: &mir_types::Type) -> Option<std::sync::Arc<str>> {
    match ty.types.as_slice() {
        [mir_types::Atomic::TNamedObject { fqcn, .. }] => Some(fqcn.as_ref().into()),
        atoms if !atoms.is_empty() && atoms.iter().all(|a| a.is_definitely_non_object()) => None,
        _ => Some(std::sync::Arc::from("*")),
    }
}

/// A literal array key as a [`Name`]: `'id'`, `3`.
pub(crate) fn literal_key_name(index: Option<&Expr>) -> Option<mir_types::Name> {
    match &index?.kind {
        ExprKind::String(s) => Some(mir_types::Name::new(s.as_str())),
        ExprKind::Int(i) => Some(mir_types::Name::new(&i.to_string())),
        _ => None,
    }
}

/// The literal strings and ints an array literal lists, or a variable known to hold such a list.
pub(crate) fn literal_list_values(
    expr: &Expr,
    ctx: &FlowState,
) -> Option<std::sync::Arc<[mir_types::Name]>> {
    const MAX_VALUES: usize = 16;
    match &expr.kind {
        ExprKind::Array(elements) => {
            if elements.is_empty() || elements.len() > MAX_VALUES {
                return None;
            }
            let mut values = Vec::with_capacity(elements.len());
            for el in elements.iter() {
                if el.is_spread() || el.is_by_ref() {
                    return None;
                }
                let value = literal_key_name(Some(el.value()))?;
                if !values.contains(&value) {
                    values.push(value);
                }
            }
            Some(values.into())
        }
        ExprKind::Variable(name) => {
            match ctx
                .literal_values
                .get(&mir_types::Name::from(name.trim_start_matches('$')))?
            {
                crate::flow_state::LiteralValues::List(values) => Some(values.clone()),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The literal keys a non-literal `index` stands for: a variable holding one of a few literals.
pub(crate) fn one_of_literal_keys(
    index: Option<&Expr>,
    ctx: &FlowState,
) -> Option<std::sync::Arc<[mir_types::Name]>> {
    if ctx.literal_values.is_empty() {
        return None;
    }
    let ExprKind::Variable(name) = &index?.kind else {
        return None;
    };
    match ctx
        .literal_values
        .get(&mir_types::Name::from(name.trim_start_matches('$')))?
    {
        crate::flow_state::LiteralValues::One(values) => Some(values.clone()),
        _ => None,
    }
}

/// Record a write of `taint` to an array element, per key where the base is
/// a variable (`$a['k']`, `$a['k']['x']`) and for the whole base otherwise.
fn taint_array_element_write(
    aa: &php_ast::owned::ArrayAccessExpr,
    ctx: &mut FlowState,
    db: &dyn MirDatabase,
    file: &str,
    taint: Taint,
    replace: bool,
) {
    match &aa.array.kind {
        ExprKind::Variable(name) => {
            let key = literal_key_name(aa.index.as_ref());
            if let (None, Some(keys)) = (key, one_of_literal_keys(aa.index.as_ref(), ctx)) {
                // Any one of the keys may be written, so each keeps what it held.
                for key in keys.iter() {
                    ctx.write_key_taint(name, Some(*key), taint, replace && keys.len() == 1);
                }
                return;
            }
            ctx.write_key_taint(name, key, taint, replace && key.is_some());
            if let (None, Some(index)) = (key, aa.index.as_ref()) {
                ctx.taint_key_names(name, crate::taint::expr_taint(index, ctx, db, file));
            }
        }
        ExprKind::ArrayAccess(inner) => match &inner.array.kind {
            ExprKind::Variable(name) => {
                let key = literal_key_name(inner.index.as_ref());
                match (key, one_of_literal_keys(inner.index.as_ref(), ctx)) {
                    (None, Some(keys)) => {
                        for key in keys.iter() {
                            ctx.write_key_taint(name, Some(*key), taint, false);
                        }
                    }
                    _ => ctx.write_key_taint(name, key, taint, false),
                }
                if let (None, None, Some(index)) = (
                    key,
                    one_of_literal_keys(inner.index.as_ref(), ctx),
                    inner.index.as_ref(),
                ) {
                    ctx.taint_key_names(name, crate::taint::expr_taint(index, ctx, db, file));
                }
                if let Some(index) = aa.index.as_ref() {
                    let taint = crate::taint::expr_taint(index, ctx, db, file);
                    ctx.taint_element_key_names(name, taint);
                }
            }
            _ => taint_array_write_base(&aa.array, ctx, db, file, taint),
        },
        ExprKind::PropertyAccess(pa) => {
            match (
                &pa.object.kind,
                extract_string_from_expr(&pa.property),
                literal_key_name(aa.index.as_ref()),
            ) {
                (ExprKind::Variable(obj_var), Some(prop), Some(key)) => {
                    ctx.write_prop_key_taint(obj_var, &prop, key, taint, replace)
                }
                _ => taint_array_write_base(&aa.array, ctx, db, file, taint),
            }
        }
        _ => taint_array_write_base(&aa.array, ctx, db, file, taint),
    }
}

/// Per-key taint of an array literal's values. With `computed_keys`, a computed key's value may
/// land under any key, and the key's own taint is left to the key names.
fn array_literal_key_taints(
    elements: &[php_ast::owned::ArrayElement],
    computed_keys: bool,
    ctx: &FlowState,
    db: &dyn MirDatabase,
    file: &str,
) -> Option<crate::flow_state::KeyTaint> {
    let mut keys = crate::flow_state::KeyTaint::default();
    let mut next_index = Some(0i64);
    for el in elements {
        if el.is_spread() || el.is_by_ref() {
            return None;
        }
        let value = crate::taint::value_taint(el.value(), ctx, db, file);
        let key = match el.key.as_ref() {
            None => {
                let index = next_index?;
                next_index = index.checked_add(1);
                mir_types::Name::new(&index.to_string())
            }
            Some(key) => match literal_key_name(Some(key)) {
                Some(name) => {
                    if let (ExprKind::Int(i), Some(index)) = (&key.kind, next_index) {
                        next_index = i.checked_add(1).map(|after| index.max(after));
                    }
                    name
                }
                None if computed_keys => {
                    next_index = None;
                    keys.rest |= value;
                    for (_, taint) in &mut keys.keys {
                        *taint |= value;
                    }
                    continue;
                }
                None => return None,
            },
        };
        keys.set(key, value);
    }
    Some(keys)
}

/// Per-key taint of the array `value` evaluates to, when its elements are tracked apart.
pub(crate) fn value_key_taints(
    value: &Expr,
    ctx: &FlowState,
    db: &dyn MirDatabase,
    file: &str,
) -> Option<crate::flow_state::KeyTaint> {
    let exact_keys = crate::taint::exact_key_names(value, ctx, db, file).is_some();
    assigned_key_taints(value, exact_keys, ctx, db, file)
}

/// [`value_key_taints`] of a returned array, an argument the body holds whole spread by key.
pub(crate) fn returned_key_taints(
    value: &Expr,
    ctx: &FlowState,
    db: &dyn MirDatabase,
    file: &str,
) -> Option<crate::flow_state::KeyTaint> {
    let union = |operands: &[&Expr]| {
        operands
            .iter()
            .try_fold(crate::flow_state::KeyTaint::default(), |keys, operand| {
                Some(keys.union(&returned_key_taints(operand, ctx, db, file)?))
            })
    };
    match &value.kind {
        ExprKind::Parenthesized(inner) => returned_key_taints(inner, ctx, db, file),
        ExprKind::Variable(name) if ctx.key_taints(name).is_none() => {
            let rest = ctx.var_taint(name);
            let spread = rest.label_slots().intersection(ctx.param_wholes(name));
            (!spread.is_empty()).then(|| crate::flow_state::KeyTaint {
                rest,
                keys: Vec::new(),
                spread,
                rest_parts: Taint::NONE,
            })
        }
        ExprKind::FunctionCall(fc) if merge_operands(fc, db, file).is_some() => {
            union(&merge_operands(fc, db, file)?)
        }
        ExprKind::Binary(op) if op.op == BinaryOp::Add => union(&[&op.left, &op.right]),
        _ => value_key_taints(value, ctx, db, file),
    }
}

/// The arrays an `array_merge()` or `array_replace()` call combines.
pub(crate) fn merge_operands<'e>(
    fc: &'e php_ast::owned::FunctionCallExpr,
    db: &dyn MirDatabase,
    file: &str,
) -> Option<Vec<&'e Expr>> {
    use crate::ast_ext::{ArgExt as _, FunctionRefExt as _};
    let function = fc.name.kind.function_ref(db, file)?;
    let name = function.global_name(db, file)?;
    if !name.eq_ignore_ascii_case("array_merge") && !name.eq_ignore_ascii_case("array_replace") {
        return None;
    }
    if fc.args.iter().any(|a| a.unpack() || a.name.is_some()) {
        return None;
    }
    Some(fc.args.iter().filter_map(|a| a.value()).collect())
}

/// Per-key taint of the array an assignment stores, when its values are known apart from its keys.
/// With `exact_keys`, the key names are tracked apart, so computed keys may stay out of the values.
fn assigned_key_taints(
    value: &Expr,
    exact_keys: bool,
    ctx: &FlowState,
    db: &dyn MirDatabase,
    file: &str,
) -> Option<crate::flow_state::KeyTaint> {
    match &value.kind {
        ExprKind::Parenthesized(inner) => assigned_key_taints(inner, exact_keys, ctx, db, file),
        ExprKind::Array(elements) => array_literal_key_taints(elements, exact_keys, ctx, db, file),
        ExprKind::Variable(source) => ctx.key_taints(source).cloned(),
        // `$args + $defaults`: each key from either side.
        ExprKind::Binary(op) if op.op == BinaryOp::Add => {
            let left = assigned_key_taints(&op.left, false, ctx, db, file)?;
            let right = assigned_key_taints(&op.right, false, ctx, db, file)?;
            Some(left.union(&right))
        }
        ExprKind::FunctionCall(fc) => merged_key_taints(fc, ctx, db, file)
            .or_else(|| intersected_key_taints(fc, ctx, db, file))
            .or_else(|| crate::taint::compact_key_taints(fc, ctx, db, file))
            .or_else(|| {
                exact_keys
                    .then(|| crate::taint::keyed_builtin_value_taints(fc, ctx, db, file))
                    .flatten()
            })
            .or_else(|| crate::taint::call_return_elements(value, ctx, db, file)),
        ExprKind::MethodCall(mc) => {
            crate::taint::validated_call_keys(&mc.object, &mc.method, &mc.args, ctx, db, file)
                .or_else(|| crate::taint::call_return_elements(value, ctx, db, file))
        }
        ExprKind::NullsafeMethodCall(_) | ExprKind::StaticMethodCall(_) => {
            crate::taint::call_return_elements(value, ctx, db, file)
        }
        // `$ids ? array_flip($ids) : false`: what either branch stores.
        ExprKind::Ternary(t) if exact_keys => {
            let then_keys = match &t.then_expr {
                Some(then_expr) => assigned_key_taints(then_expr, true, ctx, db, file)?,
                None => assigned_key_taints(&t.condition, true, ctx, db, file)?,
            };
            let else_keys = assigned_key_taints(&t.else_expr, true, ctx, db, file)?;
            Some(then_keys.union(&else_keys))
        }
        ExprKind::Bool(_) | ExprKind::Null | ExprKind::Int(_) | ExprKind::Float(_)
            if exact_keys =>
        {
            Some(crate::flow_state::KeyTaint::default())
        }
        _ => None,
    }
}

/// Per-key taint of `array_intersect_key($array, $keys)` where `$keys` lists literal keys
/// (`['a' => true]` or `array_flip(['a'])`): only those keys of `$array`, nothing else.
fn intersected_key_taints(
    fc: &php_ast::owned::FunctionCallExpr,
    ctx: &FlowState,
    db: &dyn MirDatabase,
    file: &str,
) -> Option<crate::flow_state::KeyTaint> {
    use crate::ast_ext::FunctionRefExt as _;
    let function = fc.name.kind.function_ref(db, file)?;
    if !function
        .global_name(db, file)?
        .eq_ignore_ascii_case("array_intersect_key")
    {
        return None;
    }
    intersected_arg_key_taints(&fc.args, ctx, db, file)
}

/// [`intersected_key_taints`] given the call's arguments.
pub(crate) fn intersected_arg_key_taints(
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    db: &dyn MirDatabase,
    file: &str,
) -> Option<crate::flow_state::KeyTaint> {
    use crate::ast_ext::ArgExt as _;
    if args.len() != 2 || args.iter().any(|a| a.unpack() || a.name.is_some()) {
        return None;
    }
    let array = args[0].value()?;
    let kept = listed_keys(args[1].value()?, ctx, db, file)?;
    let literal = match &array.kind {
        ExprKind::Array(elements) => {
            Some(array_literal_key_taints(elements, false, ctx, db, file)?)
        }
        _ => None,
    };
    let mut keys = crate::flow_state::KeyTaint::default();
    // Past the element label slots, a parameter's key keeps its whole label, marked spread.
    if let (ExprKind::Variable(name), None) = (&array.kind, &literal) {
        keys.spread = match ctx.key_taints(name) {
            Some(held) => held.spread,
            None => ctx
                .var_taint(name)
                .label_slots()
                .intersection(ctx.param_wholes(name)),
        };
    }
    for key in kept.iter() {
        let taint = match (&array.kind, &literal) {
            (_, Some(literal)) => literal.get(*key),
            (ExprKind::Variable(name), None) => {
                let name = name.trim_start_matches('$');
                crate::taint::param_element_labels(name, *key, ctx.key_taint(name, *key), ctx)
            }
            _ => crate::taint::value_taint(array, ctx, db, file),
        };
        keys.set(*key, taint);
    }
    Some(keys)
}

/// The literal keys an array literal with literal keys, or `array_flip()` of a literal list, has.
fn listed_keys(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn MirDatabase,
    file: &str,
) -> Option<std::sync::Arc<[mir_types::Name]>> {
    use crate::ast_ext::{ArgExt as _, FunctionRefExt as _};
    match &expr.kind {
        ExprKind::Array(elements) => elements
            .iter()
            .map(|el| {
                if el.is_spread() {
                    return None;
                }
                literal_key_name(el.key.as_ref())
            })
            .collect::<Option<Vec<_>>>()
            .map(Into::into),
        ExprKind::FunctionCall(fc) => {
            let function = fc.name.kind.function_ref(db, file)?;
            if !function
                .global_name(db, file)?
                .eq_ignore_ascii_case("array_flip")
                || fc.args.len() != 1
                || fc.args[0].unpack()
            {
                return None;
            }
            literal_list_values(fc.args[0].value()?, ctx)
        }
        _ => None,
    }
}

/// Per-key taint of `array_merge()` or `array_replace()` of arrays with literal string keys or
/// none tracked: each key may come from any argument. `None` for an integer key, which
/// `array_merge()` renumbers.
fn merged_key_taints(
    fc: &php_ast::owned::FunctionCallExpr,
    ctx: &FlowState,
    db: &dyn MirDatabase,
    file: &str,
) -> Option<crate::flow_state::KeyTaint> {
    let tracked: Vec<(&Expr, Option<crate::flow_state::KeyTaint>)> = merge_operands(fc, db, file)?
        .into_iter()
        .map(|value| {
            let keys = match &value.kind {
                ExprKind::Array(elements) => {
                    array_literal_key_taints(elements, false, ctx, db, file)
                }
                ExprKind::Variable(source) => ctx.key_taints(source).cloned(),
                _ => None,
            };
            (value, keys)
        })
        .collect();
    let keys: Vec<mir_types::Name> = tracked
        .iter()
        .filter_map(|(_, keys)| keys.as_ref())
        .flat_map(|keys| keys.keys.iter().map(|(k, _)| *k))
        .collect();
    if keys.is_empty() || keys.iter().any(|k| k.as_str().parse::<i64>().is_ok()) {
        return None;
    }
    let mut merged = crate::flow_state::KeyTaint::default();
    for (value, keys) in &tracked {
        let whole = || crate::taint::value_taint(value, ctx, db, file);
        merged.rest |= keys.as_ref().map_or_else(whole, |k| k.rest);
    }
    for key in keys {
        let taint = tracked.iter().fold(Taint::NONE, |acc, (value, keys)| {
            acc | match (&value.kind, keys) {
                (ExprKind::Variable(source), _) => ctx.key_taint(source, key),
                (_, Some(keys)) => keys.get(key),
                _ => crate::taint::value_taint(value, ctx, db, file),
            }
        });
        merged.set(key, taint);
    }
    Some(merged)
}

/// Apply a compound-assignment's taint outcome to its target — shared by
/// the arithmetic (`+=` family) and `??=` arms, both of which need the same
/// four-way target-shape taint set/clear that `.=`'s own arm already
/// inlines for itself (kept separate there since it sits alongside
/// concat-specific string-length logic).
fn apply_compound_assign_taint(
    target: &Expr,
    taint: Taint,
    ctx: &mut FlowState,
    db: &dyn MirDatabase,
    file: &str,
) {
    match &target.kind {
        ExprKind::Variable(name) => ctx.set_var_taint(name.as_ref(), taint),
        ExprKind::PropertyAccess(pa) => {
            if let ExprKind::Variable(obj_var) = &pa.object.kind {
                if let Some(prop_name) = extract_string_from_expr(&pa.property) {
                    ctx.set_prop_taint(obj_var.trim_start_matches('$'), &prop_name, taint);
                }
            }
        }
        // Coarse, monotonic array-element taint (matching every other
        // taint-propagating array-element arm) — only ever set, never
        // cleared, since a single tainted element must not clean the whole
        // container just because THIS write happened to be untainted.
        ExprKind::ArrayAccess(aa) => {
            taint_array_element_write(aa, ctx, db, file, taint, false);
        }
        ExprKind::StaticPropertyAccess(spa) => {
            if let Some((fqcn, prop_name)) = resolve_static_prop_target(spa, ctx, db, file) {
                ctx.set_static_prop_taint(&fqcn, &prop_name, taint);
            }
        }
        _ => {}
    }
}

/// `$var += ['key' => $v]` adds only the keys the array lacks: each listed key may hold either
/// value, every other key keeps its taint. `false` unless all the literal's keys are literal.
fn union_keys_taint(
    target: &Expr,
    value: &Expr,
    ctx: &mut FlowState,
    db: &dyn MirDatabase,
    file: &str,
) -> bool {
    let (ExprKind::Variable(name), ExprKind::Array(elements)) = (&target.kind, &value.kind) else {
        return false;
    };
    let keys: Option<Vec<(mir_types::Name, Taint)>> = elements
        .iter()
        .map(|el| {
            let key = literal_key_name(el.key.as_ref())?;
            Some((key, crate::taint::value_taint(el.value(), ctx, db, file)))
        })
        .collect();
    let Some(keys) = keys else {
        return false;
    };
    for (key, taint) in keys {
        let merged = ctx.key_taint(name, key) | taint;
        ctx.write_key_taint(name, Some(key), merged, true);
    }
    true
}

/// Walk through a chain of property accesses (`$this->cache->v`'s object is
/// `$this->cache`, whose own object is `$this`) to find the root variable
/// name, or `None` if the chain doesn't bottom out in a bare variable (e.g.
/// a method-call result). Lets a purity/immutability check that only cares
/// about "is this ultimately reachable from `$this`/a parameter" match a
/// chained receiver the same way it already matches a direct one.
pub(crate) fn root_receiver_var(expr: &Expr) -> Option<&str> {
    match &expr.kind {
        ExprKind::Variable(name) => Some(name.as_ref()),
        ExprKind::PropertyAccess(pa) | ExprKind::NullsafePropertyAccess(pa) => {
            root_receiver_var(&pa.object)
        }
        // `$this->caches[0]->v = 5` — an array-index hop in the middle of the
        // chain (`$this->caches[0]`) is still reachable from `$this`/a
        // parameter, same as a bare property hop; walk through it the same
        // way instead of bailing out to `None`.
        ExprKind::ArrayAccess(aa) => root_receiver_var(&aa.array),
        _ => None,
    }
}

/// Resolve a (possibly chained) property-access receiver's declared type —
/// e.g. the `$this->cache` part of `$this->cache->v` — by walking each hop's
/// declared property type via `find_property_in_chain`, instead of requiring
/// the receiver to literally BE a bare variable. Doesn't consult
/// `ctx.get_prop_refined` (unlike `narrowing::resolve_prop_current_type`):
/// callers (a readonly check, and `taint.rs`'s taint-source method-call
/// check) both only care about the property's *declared* type, not a
/// condition-narrowed one. Not re-running `self.analyze` here is
/// deliberate — the operand was already analyzed by the surrounding read,
/// and a fresh `analyze` call would double-report its diagnostics.
pub(crate) fn resolve_chained_receiver_type(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn MirDatabase,
    file: &str,
) -> Option<Type> {
    crate::recursion::ensure_stack(|| resolve_receiver_hop(expr, ctx, db, file))
}

fn resolve_receiver_hop(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn MirDatabase,
    file: &str,
) -> Option<Type> {
    match &expr.kind {
        ExprKind::Variable(name) => Some(ctx.get_var(name)),
        // `self::$repo->getInput()` — a static-property hop in the middle of
        // the chain had no counterpart either, unlike the read-side
        // `StaticPropertyAccess` handling `taint.rs` already has at the TOP
        // level (a bare `self::$repo` receiver, not one more hop deep).
        ExprKind::StaticPropertyAccess(spa) => {
            let (fqcn, prop_name) = resolve_static_prop_target(spa, ctx, db, file)?;
            let (_, prop_def) = crate::db::find_property_in_chain(
                db,
                crate::db::Fqcn::from_str(db, fqcn.as_ref()),
                &prop_name,
            )?;
            Some((*prop_def.ty.as_deref()?).clone())
        }
        // `Factory::repo()->getInput()` — a static-method-call hop in the
        // middle of the chain, the static-call counterpart of the
        // `MethodCall` arm below.
        ExprKind::StaticMethodCall(smc) => {
            let resolved = smc.class.kind.resolve_name_ref(db, file)?;
            let fqcn: std::sync::Arc<str> = match resolved.as_str() {
                "self" | "static" => ctx.self_fqcn.clone().or_else(|| ctx.static_fqcn.clone())?,
                "parent" => ctx.parent_fqcn.clone()?,
                s => std::sync::Arc::from(s),
            };
            let ExprKind::Identifier(method_name) = &smc.method.kind else {
                return None;
            };
            let method_lower = crate::util::php_ident_lowercase(method_name.as_ref());
            let (_, method_def) = crate::db::find_method_respecting_precedence(
                db,
                crate::db::Fqcn::from_str(db, fqcn.as_ref()),
                &method_lower,
            )?;
            Some((*method_def.return_type.as_deref()?).clone())
        }
        ExprKind::PropertyAccess(pa) | ExprKind::NullsafePropertyAccess(pa) => {
            let obj_ty = resolve_chained_receiver_type(&pa.object, ctx, db, file)?;
            let prop_name = extract_string_from_expr(&pa.property)?;
            let mut result = Type::empty();
            for atomic in &obj_ty.types {
                if let Atomic::TNamedObject { fqcn, .. }
                | Atomic::TSelf { fqcn }
                | Atomic::TStaticObject { fqcn }
                | Atomic::TParent { fqcn } = atomic
                {
                    if let Some((_, prop_def)) = crate::db::find_property_in_chain(
                        db,
                        crate::db::Fqcn::from_str(db, fqcn.as_ref()),
                        &prop_name,
                    ) {
                        if let Some(ty) = prop_def.ty.as_deref() {
                            result.merge_with(ty);
                        }
                    }
                }
            }
            Some(result)
        }
        // `$this->repos['main']->getInput()` — an array-index hop in the
        // middle of the chain is still reachable from `$this`/a parameter,
        // same as `root_receiver_var`'s own array-index arm above; this
        // resolver had no counterpart, so a chain with an index hop
        // silently broke off with `None` instead of yielding the element
        // type callers (e.g. the `@taint-source` method-call check) need.
        ExprKind::ArrayAccess(aa) => {
            let base_ty = resolve_chained_receiver_type(&aa.array, ctx, db, file)?;
            let mut result = Type::empty();
            for atomic in &base_ty.types {
                match atomic {
                    Atomic::TArray { value, .. } | Atomic::TNonEmptyArray { value, .. } => {
                        result.merge_with(value);
                    }
                    Atomic::TList { value } | Atomic::TNonEmptyList { value } => {
                        result.merge_with(value);
                    }
                    Atomic::TKeyedArray { properties, .. } => {
                        for prop in properties.values() {
                            result.merge_with(&prop.ty);
                        }
                    }
                    _ => {}
                }
            }
            Some(result)
        }
        // `$http->params()->get('id')` — an intermediate METHOD-CALL hop in
        // the chain (as opposed to a property/array-index hop, both already
        // handled above) had no counterpart either, so a `@taint-source`
        // method resolved through one more hop than a bare property/array
        // chain silently broke off with `None`. Resolves the called
        // method's declared return type, same shape as the property arm's
        // `find_property_in_chain` lookup.
        ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) => {
            let obj_ty = resolve_chained_receiver_type(&mc.object, ctx, db, file)?;
            let ExprKind::Identifier(method_name) = &mc.method.kind else {
                return None;
            };
            let method_lower = crate::util::php_ident_lowercase(method_name.as_ref());
            let mut result = Type::empty();
            for atomic in &obj_ty.types {
                if let Atomic::TNamedObject { fqcn, .. }
                | Atomic::TSelf { fqcn }
                | Atomic::TStaticObject { fqcn }
                | Atomic::TParent { fqcn } = atomic
                {
                    if let Some((_, method_def)) = crate::db::find_method_respecting_precedence(
                        db,
                        crate::db::Fqcn::from_str(db, fqcn.as_ref()),
                        &method_lower,
                    ) {
                        if let Some(ty) = method_def.return_type.as_deref() {
                            result.merge_with(ty);
                        }
                    }
                }
            }
            Some(result)
        }
        _ => None,
    }
}

impl<'a> ExpressionAnalyzer<'a> {
    /// Remember why `$name = value` left `$name` untyped, for later `UntracedTaint` reasons.
    pub(crate) fn note_untyped_origin(
        &mut self,
        name: &str,
        value: &Expr,
        value_ty: &Type,
        ctx: &FlowState,
    ) {
        if ctx.summarizing_taint {
            return;
        }
        let key = mir_types::Name::from(name.trim_start_matches('$'));
        if value_ty.is_mixed() {
            let reason = crate::taint::unknown_type_reason(self, value, ctx);
            self.untyped_origins.insert(key, reason);
        } else if !self.untyped_origins.is_empty() {
            self.untyped_origins.remove(&key);
        }
    }

    pub(super) fn analyze_assign(
        &mut self,
        a: &AssignExpr,
        expr_span: Span,
        ctx: &mut FlowState,
    ) -> Type {
        if self.db.taint_analysis() {
            crate::taint::check_mass_assignment(self, &a.target, ctx, expr_span);
            crate::taint::check_environment_write(self, &a.target, &a.value, ctx, expr_span);
        }
        let rhs_taint = crate::taint::expr_taint(&a.value, ctx, self.db, &self.file);
        let rhs_plain = !a.by_ref
            && !rhs_taint.concrete().is_empty()
            && !crate::taint::value_may_hold_object(&a.value, ctx, self.db, &self.file);
        // A reference to a plain variable holds that variable's own value.
        let rhs_parts = if a.by_ref
            && !matches!(
                a.value.kind,
                ExprKind::Variable(_) | ExprKind::PropertyAccess(_)
            ) {
            Taint::NONE
        } else {
            crate::taint::param_parts(&a.value, ctx, self.db, &self.file)
        };
        // Snapshot which variables were already in consumed_write_locs before
        // analyzing the RHS. When the LHS target variable is consumed DURING RHS
        // analysis (e.g. `$x = f($x)`) the new write to `$x` must be re-armed so it
        // can be independently detected as dead — this mirrors the pre-existing re-arm
        // logic. But variables consumed BEFORE the RHS (carry-forward from a prior
        // loop iteration) must NOT be re-armed, to prevent false "unused" reports on
        // patterns like `foreach (...) { use($prev); $prev = $item; }`.
        let target_var_name: Option<&str> = match &a.target.kind {
            ExprKind::Variable(v) => Some(v),
            _ => None,
        };
        let pre_rhs_consumed_count = target_var_name.map(|name| {
            let sym = mir_types::Name::from(name);
            ctx.consumed_write_locs
                .iter()
                .filter(|(n, _)| *n == sym)
                .count()
        });
        // Let a closure literal on the RHS know which variable it's being
        // assigned to, so `$f = function () use (&$f) {...}` can be told
        // apart from an unrelated by-ref out-param capture — see
        // `FlowState::self_ref_closure_hint`.
        let prev_self_ref_hint = ctx.self_ref_closure_hint.take();
        if a.op == AssignOp::Assign && !a.by_ref {
            let is_closure = matches!(a.value.kind, ExprKind::Closure(_));
            ctx.self_ref_closure_hint =
                target_var_name.map(|n| (mir_types::Name::from(n), is_closure));
        }
        self.vivifying_reference = a.by_ref && matches!(a.value.kind, ExprKind::ArrayAccess(_));
        if self.vivifying_reference {
            super::helpers::vivify_reference_base(&a.value, ctx);
        }
        if let (true, ExprKind::PropertyAccess(pa)) = (a.by_ref, &a.value.kind) {
            self.check_dynamic_property_write_base(pa, ctx, expr_span);
        }
        // A compound assignment evaluates its target's offsets before the value,
        // so `$cache[$k = key()] ??= load($k)` defines `$k` for the right-hand side.
        if a.op != AssignOp::Assign {
            let mut base = &a.target;
            while let ExprKind::ArrayAccess(aa) = &base.kind {
                if let Some(idx) = aa.index.as_ref() {
                    if matches!(idx.kind, ExprKind::Assign(_)) {
                        self.analyze(idx, ctx);
                    }
                }
                base = &aa.array;
            }
        }
        let null_default_param = target_var_name
            .filter(|_| !a.by_ref && self.db.taint_analysis())
            .and_then(|name| null_default_param(name, a.op, ctx));
        let rhs_is_conditional =
            a.op == AssignOp::Coalesce && !coalesce_rhs_always_runs(&a.target, ctx);
        let rhs_ty = if rhs_is_conditional {
            let pre_rhs_ctx = ctx.clone();
            let mut rhs_ctx = ctx.branch();
            let ty = self.analyze(&a.value, &mut rhs_ctx);
            *ctx = FlowState::merge_branches(&pre_rhs_ctx, pre_rhs_ctx.clone(), Some(rhs_ctx));
            ty
        } else {
            self.analyze(&a.value, ctx)
        };
        self.vivifying_reference = false;
        ctx.self_ref_closure_hint = prev_self_ref_hint;
        if let (AssignOp::Assign, Some(name)) = (a.op, target_var_name) {
            self.note_untyped_origin(name, &a.value, &rhs_ty, ctx);
        }
        if rhs_ty.is_never() && !rhs_is_conditional {
            if a.op == AssignOp::Coalesce {
                // `??=` reads its target before it diverges.
                self.with_existence_check(|ea| ea.analyze(&a.target, ctx));
            }
            return rhs_ty;
        }
        crate::narrowing::forget_element_write(&a.target, ctx);
        // A closure passed as a callback has a summary only once it was analyzed.
        let rhs_taint = if crate::taint::has_closure_argument(&a.value) {
            crate::taint::expr_taint(&a.value, ctx, self.db, &self.file)
        } else {
            rhs_taint
        };
        let global = match &a.target.kind {
            ExprKind::Variable(name)
                if self
                    .taint_summary
                    .is_declared_global(name.trim_start_matches('$')) =>
            {
                Some(name.trim_start_matches('$'))
            }
            ExprKind::ArrayAccess(aa) => crate::taint::globals_entry(aa),
            _ => None,
        };
        if let Some(global) = global {
            let key = crate::db::taint_sources::global_write_key(None, global);
            self.taint_summary.record_global_write(key, rhs_taint);
        }
        if let Some(key) = crate::taint::own_property_written(&a.target, ctx, self.db, &self.file) {
            let plain_this_write = a.op == AssignOp::Assign
                && !a.by_ref
                && matches!(&a.target.kind, ExprKind::PropertyAccess(pa)
                    if matches!(&pa.object.kind, ExprKind::Variable(v) if &**v == "this"));
            if plain_this_write {
                self.taint_summary.note_prop_overwrite(key);
            } else if !crate::taint::is_injection_safe_type(&rhs_ty) {
                self.taint_summary.record_prop_write(key, rhs_taint);
            }
            let source = rhs_taint.concrete();
            if !source.is_empty() && self.taint_summary.prop_source_via(key).is_none() {
                let trail = crate::taint::taint_trail(
                    &a.value,
                    source,
                    ctx,
                    self.db,
                    &self.file,
                    self.source,
                );
                if !trail.is_empty() {
                    let trail = crate::taint::extend_trail(trail, &a.target, self.source);
                    self.taint_summary.record_prop_source_via(key, &trail);
                }
            }
        }
        if let (Some(name), Some(param)) = (target_var_name, null_default_param) {
            let (line, col_start) = self.offset_to_line_col(a.target.span.start);
            let (line_end, col_end) = self.offset_to_line_col(a.target.span.end);
            self.taint_summary.record_null_default(
                mir_types::Name::from(name.trim_start_matches('$')),
                (line, col_start, line_end, col_end),
                param,
                rhs_taint.concrete(),
            );
        }
        match a.op {
            AssignOp::Assign => {
                // `$x =& $this->prop;` — record the alias so a later PLAIN
                // `$x = value` write (which mutates `$this->prop` through the
                // reference, not just `$x` itself) can run the same
                // purity/immutability gate a direct `$this->prop = value`
                // write already does. Narrow: only this one AST-visible
                // shape (a bare local variable ref-aliased directly to a
                // var-receiver property) is tracked.
                if a.by_ref {
                    if let ExprKind::Variable(target_name) = &a.target.kind {
                        // Writes to either side of a reference are seen through the other.
                        ctx.foreach_byref_var_names
                            .insert(mir_types::Name::from(target_name.as_ref()));
                        if let ExprKind::Variable(source) = &a.value.kind {
                            ctx.foreach_byref_var_names
                                .insert(mir_types::Name::from(source.as_ref()));
                        }
                        if let ExprKind::PropertyAccess(pa) = &a.value.kind {
                            if let ExprKind::Variable(recv_name) = &pa.object.kind {
                                if let Some(prop_name) = extract_string_from_expr(&pa.property) {
                                    ctx.set_ref_alias(target_name, recv_name, &prop_name);
                                }
                            }
                        }
                    }
                }
                // `$clone = clone $this;` — record that `$clone` directly
                // holds a fresh, unaliased clone, so a later write through it
                // (the standard immutable "wither" idiom) isn't mistaken for
                // an externally-visible mutation. Any other plain reassignment
                // of the same variable clears the marker: the new value may
                // not be a fresh clone.
                if !a.by_ref {
                    if let ExprKind::Variable(target_name) = &a.target.kind {
                        if matches!(&a.value.kind, ExprKind::Clone(_) | ExprKind::CloneWith(..)) {
                            ctx.mark_cloned_local(target_name);
                        } else {
                            ctx.clear_cloned_local(target_name);
                        }
                    }
                }
                // `$this->reserved = str_repeat('x', 32768)` reserves memory
                // to free on fatal errors: the write is the use.
                self.pure_write_target = !a.by_ref
                    && !matches!(&a.value.kind, ExprKind::FunctionCall(fc)
                    if fc.name.kind.name_bare().is_some_and(|n| {
                        n.trim_start_matches('\\').eq_ignore_ascii_case("str_repeat")
                    }));
                // `$a = &$b` rebinds `$a`, leaving the variables it shared a value with alone.
                if let (true, ExprKind::Variable(name)) = (a.by_ref, &a.target.kind) {
                    ctx.unbind_ref(name);
                }
                self.assign_to_target(&a.target, rhs_ty.clone(), ctx, expr_span);
                // In script scope `$GLOBALS['x']` is the variable `$x`.
                if let ExprKind::ArrayAccess(aa) = &a.target.kind {
                    if let Some(name) =
                        crate::taint::globals_entry(aa).filter(|_| !ctx.in_function_like)
                    {
                        let taint = crate::taint::expr_taint(&a.value, ctx, self.db, &self.file);
                        ctx.set_var(name, rhs_ty.clone());
                        ctx.set_var_taint(name, taint);
                    }
                }
                if let (ExprKind::Variable(name), Some(block)) = (
                    &a.target.kind,
                    crate::frameworks::wordpress::registered_block_name(self.db, &a.value),
                ) {
                    std::sync::Arc::make_mut(&mut ctx.block_types)
                        .insert(mir_types::Name::from(name.trim_start_matches('$')), block);
                }
                self.pure_write_target = false;
                // A PLAIN (non-`=&`) write to a variable already ref-aliased
                // to a property mutates that property through the reference
                // — run the same purity/immutability gate a direct
                // `$this->prop = value` write already does. The `=&`
                // statement itself (handled above) only creates the alias;
                // it doesn't write the property's value, so it's excluded.
                if !a.by_ref {
                    if let ExprKind::Variable(name) = &a.target.kind {
                        if let Some((recv, prop)) = ctx.get_ref_alias(name) {
                            self.check_property_write_purity_by_name(
                                recv.as_ref(),
                                prop.as_ref(),
                                ctx,
                                expr_span,
                            );
                        }
                    }
                }
                // If the target variable was consumed during RHS analysis (e.g. `$x = f($x)`),
                // re-arm the new write location so it is treated as a fresh pending write.
                // This allows subsequent iterations to detect it as dead if never read.
                if let (Some(name), Some(pre_count)) = (target_var_name, pre_rhs_consumed_count) {
                    let sym = mir_types::Name::from(name);
                    let post_count = ctx
                        .consumed_write_locs
                        .iter()
                        .filter(|(n, _)| *n == sym)
                        .count();
                    if post_count > pre_count {
                        // Target was freshly consumed during RHS — re-arm the new write.
                        if let Some(locs) = ctx.last_write_locs.get(&sym).cloned() {
                            for loc in locs {
                                std::sync::Arc::make_mut(&mut ctx.consumed_write_locs)
                                    .remove(&(sym, loc));
                            }
                        }
                    }
                }
                match &a.target.kind {
                    ExprKind::Variable(name) => {
                        ctx.invalidate_prop_refined_receiver(name);
                        if !a.by_ref {
                            let literal = match literal_list_values(&a.value, ctx) {
                                Some(values) => {
                                    Some(crate::flow_state::LiteralValues::List(values))
                                }
                                None => crate::frameworks::drupal::lists_child_keys(
                                    &a.value, ctx, self.db, &self.file,
                                )
                                .then_some(crate::flow_state::LiteralValues::ChildKeys),
                            };
                            if let Some(literal) = literal {
                                std::sync::Arc::make_mut(&mut ctx.literal_values).insert(
                                    mir_types::Name::from(name.trim_start_matches('$')),
                                    literal,
                                );
                            }
                        }
                        let trail = (!rhs_taint.concrete().is_empty()).then(|| {
                            crate::taint::taint_trail(
                                &a.value,
                                rhs_taint.concrete(),
                                ctx,
                                self.db,
                                &self.file,
                                self.source,
                            )
                        });
                        let exact_keys = if a.by_ref {
                            None
                        } else {
                            crate::taint::exact_key_names(&a.value, ctx, self.db, &self.file)
                        };
                        let keys = assigned_key_taints(
                            &a.value,
                            exact_keys.is_some(),
                            ctx,
                            self.db,
                            &self.file,
                        );
                        match keys {
                            Some(keys) if !a.by_ref => ctx.set_key_taints(name.as_ref(), keys),
                            _ => ctx.set_var_taint(name.as_ref(), rhs_taint),
                        }
                        ctx.set_param_parts(name.as_ref(), rhs_parts);
                        if let ExprKind::Variable(source) = &a.value.kind {
                            ctx.set_param_wholes(name.as_ref(), ctx.param_wholes(source));
                        }
                        if rhs_plain {
                            ctx.mark_plain(name.as_ref());
                        }
                        if !a.by_ref {
                            let origins = crate::security::assigned_origins(
                                &a.value, ctx, self.db, &self.file,
                            );
                            ctx.mark_value_origins(name.as_ref(), origins);
                            let scope = crate::taint_guard::GuardScope {
                                ctx,
                                db: self.db,
                                file: &self.file,
                            };
                            if let Some(payload) =
                                crate::taint_guard::signed_payload_var(&a.value, scope)
                            {
                                ctx.mark_signed_payload(name.as_ref(), payload);
                            }
                        }
                        if a.by_ref {
                            ctx.alias_var(name.as_ref());
                        }
                        match (a.by_ref, &a.value.kind) {
                            (true, ExprKind::Variable(source)) => {
                                ctx.alias_var(source.as_ref());
                                ctx.clear_value_marks(mir_types::Name::from(
                                    source.trim_start_matches('$'),
                                ));
                                ctx.bind_ref(name, source);
                            }
                            (true, ExprKind::ArrayAccess(aa)) => {
                                ctx.unbind_ref(name);
                                if let ExprKind::Variable(array) = &aa.array.kind {
                                    let key = literal_key_name(aa.index.as_ref());
                                    ctx.bind_element_ref(name, array, key);
                                }
                            }
                            (true, _) => ctx.unbind_ref(name),
                            (false, _) => {}
                        }
                        let value = crate::taint::unwrap_parens(&a.value);
                        let closure =
                            crate::taint::assigned_closure(value, ctx, self.db, &self.file);
                        if let Some(closure) = closure.filter(|_| !a.by_ref) {
                            ctx.bind_closure(name.as_ref(), closure);
                        }
                        if let ExprKind::Array(elements) = &value.kind {
                            for el in elements.iter() {
                                let Some(key) = el.key.as_ref().and_then(|k| match &k.kind {
                                    ExprKind::String(s) => Some(s.as_str().to_string()),
                                    ExprKind::Int(i) => Some(i.to_string()),
                                    _ => None,
                                }) else {
                                    continue;
                                };
                                let el_value = crate::taint::unwrap_parens(el.value());
                                if let Some(closure) = crate::taint::assigned_closure(
                                    el_value, ctx, self.db, &self.file,
                                ) {
                                    let key = crate::flow_state::element_closure_key(name, &key);
                                    ctx.bind_closure(key.as_str(), closure);
                                }
                            }
                        }
                        match &value.kind {
                            ExprKind::New(new) => {
                                let props = crate::taint::constructed_prop_taints(
                                    new, ctx, self.db, &self.file,
                                );
                                ctx.clear_prop_taints(name);
                                for (prop, taint) in props {
                                    ctx.set_prop_taint(name, prop.as_str(), taint);
                                }
                            }
                            ExprKind::Variable(source) => {
                                ctx.copy_key_names(source, name);
                                ctx.inherit_prop_taints(source, name);
                                if crate::taint::type_may_hold_object(&rhs_ty) {
                                    ctx.alias_objects(name, source);
                                }
                            }
                            ExprKind::Clone(inner) => match &inner.kind {
                                ExprKind::Variable(source) => ctx.inherit_prop_taints(source, name),
                                _ => ctx.clear_prop_taints(name),
                            },
                            ExprKind::FunctionCall(_)
                            | ExprKind::MethodCall(_)
                            | ExprKind::NullsafeMethodCall(_)
                            | ExprKind::StaticMethodCall(_) => {
                                let props = crate::taint::returned_prop_taints(
                                    value, ctx, self.db, &self.file,
                                );
                                ctx.clear_prop_taints(name);
                                for (prop, taint) in props {
                                    ctx.set_prop_taint(name, prop.as_str(), taint);
                                }
                            }
                            _ => ctx.clear_prop_taints(name),
                        }
                        if let Some(keys) = exact_keys {
                            ctx.mark_exact_keys(name);
                            ctx.set_key_names(name, keys);
                            let element_keys = crate::taint::exact_element_key_names(
                                &a.value, ctx, self.db, &self.file,
                            )
                            .unwrap_or(rhs_taint);
                            ctx.set_element_key_names(name, element_keys);
                        }
                        // An object whose properties alone carry source data keeps how they got it.
                        let trail = trail.or_else(|| {
                            let held = crate::taint::object_prop_taints(
                                &a.target, ctx, self.db, &self.file,
                            )
                            .into_iter()
                            .fold(Taint::NONE, |acc, (_, taint)| acc | taint)
                            .concrete();
                            (!held.is_empty())
                                .then(|| {
                                    crate::taint::object_trail(
                                        &a.value,
                                        held,
                                        ctx,
                                        self.db,
                                        &self.file,
                                        self.source,
                                    )
                                })
                                .filter(|trail| !trail.is_empty())
                        });
                        if let Some(trail) = trail {
                            std::sync::Arc::make_mut(&mut ctx.taint_trails).insert(
                                mir_types::Name::from(name.trim_start_matches('$')),
                                crate::taint::extend_trail(trail, &a.target, self.source),
                            );
                        }
                        if !a.by_ref {
                            ctx.copy_taint_to_refs(name);
                        }
                    }
                    ExprKind::PropertyAccess(pa) => {
                        if let ExprKind::Variable(obj_var) = &pa.object.kind {
                            if let Some(prop_name) = extract_string_from_expr(&pa.property) {
                                let obj_var = obj_var.trim_start_matches('$');
                                let stored = if obj_var == "this"
                                    && crate::taint::is_injection_safe_type(&rhs_ty)
                                {
                                    Taint::NONE
                                } else {
                                    rhs_taint
                                        | match crate::taint::unwrap_parens(&a.value).kind {
                                            // A stored object carries what its properties hold.
                                            ExprKind::Variable(_) => crate::taint::held_prop_taint(
                                                &a.value, ctx, self.db, &self.file,
                                            ),
                                            _ => Taint::NONE,
                                        }
                                };
                                ctx.set_prop_taint_through_aliases(obj_var, &prop_name, stored);
                                ctx.clear_nested_prop_taints(obj_var, &prop_name);
                                if !a.by_ref {
                                    for (key, taint) in crate::taint::nested_prop_taints(
                                        &prop_name, &a.value, ctx, self.db, &self.file,
                                    ) {
                                        ctx.set_prop_taint(obj_var, key.as_str(), taint);
                                        if obj_var == "this" {
                                            self.taint_summary.note_prop_overwrite(key);
                                        }
                                    }
                                }
                                // The object keeps how its first tainted property got the data.
                                let held = stored.concrete();
                                let obj_sym = mir_types::Name::from(obj_var);
                                if !held.is_empty() && !ctx.taint_trails.contains_key(&obj_sym) {
                                    let mut trail = crate::taint::taint_trail(
                                        &a.value,
                                        held,
                                        ctx,
                                        self.db,
                                        &self.file,
                                        self.source,
                                    );
                                    if trail.is_empty() {
                                        trail = crate::taint::object_trail(
                                            &a.value,
                                            held,
                                            ctx,
                                            self.db,
                                            &self.file,
                                            self.source,
                                        );
                                    }
                                    if !trail.is_empty() {
                                        std::sync::Arc::make_mut(&mut ctx.taint_trails).insert(
                                            obj_sym,
                                            crate::taint::extend_trail(
                                                trail,
                                                &a.target,
                                                self.source,
                                            ),
                                        );
                                    }
                                }
                                if !a.by_ref {
                                    ctx.set_local_prop_taint(obj_var, &prop_name, stored);
                                    if let Some(keys) =
                                        returned_key_taints(&a.value, ctx, self.db, &self.file)
                                    {
                                        ctx.set_prop_keys(obj_var, &prop_name, keys);
                                    }
                                }
                                let value = crate::taint::unwrap_parens(&a.value);
                                let closure =
                                    crate::taint::assigned_closure(value, ctx, self.db, &self.file)
                                        .filter(|_| !a.by_ref);
                                ctx.bind_prop_closure(obj_var, &prop_name, closure);
                                let entities = crate::flow_state::ValueOrigin::ExternalEntities;
                                match crate::taint::external_entities_setting(&prop_name, value) {
                                    Some(true) => ctx.mark_value_origin(obj_var, entities),
                                    Some(false) => ctx.forget_value_origin(obj_var, entities),
                                    None => {}
                                }
                            }
                        } else {
                            // `$o->a->b = $tainted` taints `$o->a` as a whole.
                            taint_array_write_base(&pa.object, ctx, self.db, &self.file, rhs_taint);
                        }
                    }
                    // List/array destructuring (`[$a, $b] = $arr;`,
                    // `['x' => $a] = $arr;`) from a tainted source taints
                    // every destructured variable — this was the one target
                    // shape with no taint propagation at all, unlike plain
                    // variable/property assignment just above.
                    ExprKind::Array(_) => {
                        let keys = value_key_taints(&a.value, ctx, self.db, &self.file);
                        taint_destructured_keys(
                            &a.target,
                            ctx,
                            rhs_taint,
                            rhs_parts,
                            keys.as_ref(),
                        );
                    }
                    // `$arr['k'] = $tainted;` — taint the whole array (same
                    // coarse, whole-container granularity the Array-literal
                    // taint check already uses for any tainted element), so
                    // a later read of ANY key sees it as tainted. Only a
                    // simple-variable base is tracked, matching every other
                    // taint-propagating target arm above.
                    ExprKind::ArrayAccess(aa) => {
                        if let (ExprKind::Variable(array), Some(key)) = (
                            &aa.array.kind,
                            aa.index.as_ref().and_then(|k| match &k.kind {
                                ExprKind::String(s) => Some(s.as_str().to_string()),
                                ExprKind::Int(i) => Some(i.to_string()),
                                _ => None,
                            }),
                        ) {
                            let value = crate::taint::unwrap_parens(&a.value);
                            if let Some(closure) =
                                crate::taint::assigned_closure(value, ctx, self.db, &self.file)
                                    .filter(|_| !a.by_ref)
                            {
                                let key = crate::flow_state::element_closure_key(array, &key);
                                ctx.bind_closure(key.as_str(), closure);
                            }
                        }
                        let stored = rhs_taint
                            | crate::taint::held_prop_taint(&a.value, ctx, self.db, &self.file);
                        let split_before = match &aa.array.kind {
                            ExprKind::Variable(base) if !stored.is_empty() => {
                                Some((ctx.class_taints(base), ctx.var_taint(base)))
                            }
                            _ => None,
                        };
                        taint_array_element_write(aa, ctx, self.db, &self.file, stored, true);
                        if let (Some((split, prior)), ExprKind::Variable(base)) =
                            (split_before, &aa.array.kind)
                        {
                            let mut split: Vec<_> = match split {
                                Some(split) => split.to_vec(),
                                None if prior.is_empty() => Vec::new(),
                                None => vec![(Some(std::sync::Arc::from("*")), prior)],
                            };
                            split.push((value_class(&rhs_ty), stored));
                            ctx.set_class_taints(base, split.into());
                        }
                        let may_be_array = rhs_ty.is_mixed()
                            || rhs_ty.types.iter().any(mir_types::Atomic::is_array);
                        if let (true, ExprKind::Variable(base)) = (may_be_array, &aa.array.kind) {
                            let keys =
                                crate::taint::exact_key_names(&a.value, ctx, self.db, &self.file)
                                    .unwrap_or(stored);
                            ctx.taint_element_key_names(base, keys);
                        }
                    }
                    // `self::$prop = $tainted;` / `Foo::$prop = $tainted;` —
                    // static properties were entirely untracked for taint,
                    // unlike instance properties (the arm above).
                    ExprKind::StaticPropertyAccess(spa) => {
                        if let Some((fqcn, prop_name)) =
                            resolve_static_prop_target(spa, ctx, self.db, &self.file)
                        {
                            ctx.set_static_prop_taint(&fqcn, &prop_name, rhs_taint);
                            ctx.mark_static_prop_written(&fqcn, &prop_name);
                            let key = crate::db::taint_sources::prop_key(&prop_name, true);
                            self.taint_summary.record_global_write(
                                crate::db::taint_sources::global_write_key(
                                    Some(&fqcn),
                                    key.as_str(),
                                ),
                                rhs_taint,
                            );
                            let name = crate::taint::static_prop_trail_name(&fqcn, &prop_name);
                            std::sync::Arc::make_mut(&mut ctx.taint_trails).remove(&name);
                            self.record_static_prop_trail(
                                name, &a.value, &a.target, rhs_taint, ctx,
                            );
                        }
                    }
                    _ => {}
                }
                rhs_ty
            }
            AssignOp::Concat => {
                if let Some(var_name) = extract_simple_var(&a.target) {
                    // `.=` on a by-ref PARAMETER or superglobal mutates it
                    // exactly as much as a plain `=` overwrite does, but this
                    // fast path (unlike the non-variable branch below, which
                    // falls through to `assign_to_target`) never routed
                    // through any purity check at all.
                    self.check_var_write_purity(var_name, ctx, expr_span);
                    // `.=` reads the LHS before writing — mark the old write consumed.
                    ctx.mark_consumed(var_name);
                    let lhs_ty = ctx.get_var(var_name);
                    let result_ty = if let Some(ty) =
                        crate::expr::helpers::literal_concat(&lhs_ty, &rhs_ty)
                    {
                        ty
                    } else if is_non_empty_when_concat(&lhs_ty) || is_non_empty_when_concat(&rhs_ty)
                    {
                        Type::single(Atomic::TNonEmptyString)
                    } else {
                        Type::single(Atomic::TString)
                    };
                    let origins = ctx
                        .value_origins(var_name)
                        .intersection(crate::flow_state::ValueOrigin::CONTENT)
                        .union(crate::security::assigned_origins(
                            &a.value, ctx, self.db, &self.file,
                        ));
                    ctx.set_var(var_name, result_ty.clone());
                    // `.=`'s result keeps the OLD value's content (unlike plain
                    // `=`, which fully replaces it) — so it stays tainted if
                    // either side was, not just the RHS.
                    ctx.taint_var(var_name, rhs_taint);
                    ctx.mark_value_origins(var_name, origins);
                    let (line, col_start) = self.offset_to_line_col(a.target.span.start);
                    let (line_end, col_end) = self.offset_to_line_col(a.target.span.end);
                    ctx.record_var_location(var_name, line, col_start, line_end, col_end);
                    result_ty
                } else {
                    // A non-variable target (`$this->log .= 'x'`, `$arr[$k] .= 'x'`)
                    // must still be analyzed like the arithmetic compound ops below —
                    // otherwise the target's own reference recording/existence checks
                    // never run, and the concatenated type is never written back,
                    // leaving the tracked type stale.
                    let lhs_ty = self.analyze(&a.target, ctx);
                    let result_ty = if let Some(ty) =
                        crate::expr::helpers::literal_concat(&lhs_ty, &rhs_ty)
                    {
                        ty
                    } else if is_non_empty_when_concat(&lhs_ty) || is_non_empty_when_concat(&rhs_ty)
                    {
                        Type::single(Atomic::TNonEmptyString)
                    } else {
                        Type::single(Atomic::TString)
                    };
                    // Same "sticky" taint reasoning as the simple-variable branch
                    // above, mirrored per target shape the same way plain `=`
                    // already is (property/static-property tracked precisely and
                    // clearable; array-element taint is coarse and monotonic, so
                    // it only ever needs setting, never clearing).
                    match &a.target.kind {
                        ExprKind::PropertyAccess(pa) => {
                            if let ExprKind::Variable(obj_var) = &pa.object.kind {
                                if let Some(prop_name) = extract_string_from_expr(&pa.property) {
                                    let obj_var = obj_var.trim_start_matches('$');
                                    ctx.taint_prop(obj_var, &prop_name, rhs_taint);
                                }
                            }
                        }
                        ExprKind::ArrayAccess(aa) => {
                            taint_array_element_write(
                                aa, ctx, self.db, &self.file, rhs_taint, false,
                            );
                        }
                        ExprKind::StaticPropertyAccess(spa) => {
                            if let Some((fqcn, prop_name)) =
                                resolve_static_prop_target(spa, ctx, self.db, &self.file)
                            {
                                ctx.taint_static_prop(&fqcn, &prop_name, rhs_taint);
                                let name = crate::taint::static_prop_trail_name(&fqcn, &prop_name);
                                self.record_static_prop_trail(
                                    name, &a.value, &a.target, rhs_taint, ctx,
                                );
                            }
                        }
                        _ => {}
                    }
                    self.assign_to_target(&a.target, result_ty.clone(), ctx, expr_span);
                    result_ty
                }
            }
            AssignOp::Plus
            | AssignOp::Minus
            | AssignOp::Mul
            | AssignOp::Div
            | AssignOp::Mod
            | AssignOp::Pow => {
                // Capture count before LHS analysis: `$a += $i` reads $a (consuming its prior
                // write) then writes a fresh $a. Re-arm the new write so it is independently
                // trackable as a dead write — same logic as AssignOp::Assign.
                let pre_lhs_consumed_count = target_var_name.map(|name| {
                    let sym = mir_types::Name::from(name);
                    ctx.consumed_write_locs
                        .iter()
                        .filter(|(n, _)| *n == sym)
                        .count()
                });
                let lhs_ty = self.analyze(&a.target, ctx);
                let range_op = match a.op {
                    AssignOp::Plus => Some(BinaryOp::Add),
                    AssignOp::Minus => Some(BinaryOp::Sub),
                    AssignOp::Mul => Some(BinaryOp::Mul),
                    AssignOp::Div => Some(BinaryOp::Div),
                    AssignOp::Mod => Some(BinaryOp::Mod),
                    _ => None,
                };
                let range_result =
                    range_op.and_then(|op| infer_int_range_arithmetic(&lhs_ty, &rhs_ty, op));
                let result_ty = range_result
                    .or_else(|| super::binary::overloaded_number_result(&lhs_ty, &rhs_ty, false))
                    .unwrap_or_else(|| {
                        if a.op == AssignOp::Div {
                            infer_div(&lhs_ty, &rhs_ty)
                        } else if a.op == AssignOp::Mod {
                            Type::single(Atomic::TInt)
                        } else {
                            infer_arithmetic(&lhs_ty, &rhs_ty)
                        }
                    });
                // `$a += $tainted` reads the OLD value before writing, same
                // "sticky" reasoning `.=` already applies: the result stays
                // tainted if either side was, unlike plain `=` which fully
                // replaces the value.
                // Only `+` can still copy text (array union), and not with a scalar operand.
                let numeric_result = a.op != AssignOp::Plus
                    || crate::taint::is_injection_safe_type(&lhs_ty)
                    || crate::taint::is_injection_safe_type(&rhs_ty);
                let should_taint = if numeric_result {
                    Taint::NONE
                } else {
                    rhs_taint | current_target_taint(&a.target, ctx, self.db, &self.file)
                };
                self.assign_to_target(&a.target, result_ty.clone(), ctx, expr_span);
                if numeric_result {
                    apply_compound_assign_taint(&a.target, should_taint, ctx, self.db, &self.file);
                } else if !union_keys_taint(&a.target, &a.value, ctx, self.db, &self.file) {
                    match &a.target.kind {
                        // Keys the array already has keep their values; any other may come from the right.
                        ExprKind::Variable(name) => ctx.add_key_rest_taint(name, rhs_taint),
                        _ => apply_compound_assign_taint(
                            &a.target,
                            should_taint,
                            ctx,
                            self.db,
                            &self.file,
                        ),
                    }
                }
                if let (Some(name), Some(pre_count)) = (target_var_name, pre_lhs_consumed_count) {
                    let sym = mir_types::Name::from(name);
                    let post_count = ctx
                        .consumed_write_locs
                        .iter()
                        .filter(|(n, _)| *n == sym)
                        .count();
                    if post_count > pre_count {
                        if let Some(locs) = ctx.last_write_locs.get(&sym).cloned() {
                            for loc in locs {
                                std::sync::Arc::make_mut(&mut ctx.consumed_write_locs)
                                    .remove(&(sym, loc));
                            }
                        }
                    }
                }
                result_ty
            }
            AssignOp::Coalesce => {
                // `$x ??= 'y'` on an undefined `$x` is valid PHP (treated as if `$x`
                // were null) and afterwards `$x` is exactly the RHS type — not a union
                // with the `mixed` that an undefined-variable read would otherwise
                // produce.
                let is_undefined_var =
                    extract_simple_var(&a.target).is_some_and(|name| !ctx.var_is_defined(name));
                // `$arr['a'] ??= 'y'` on a single-level literal array offset: if the
                // array's shape proves the key is definitely absent (or definitely
                // present with a non-null value), we know for certain whether the
                // right-hand side runs — no need to fall back to a plain union of
                // "maybe the old value, maybe the new one".
                let literal_offset_state = match &a.target.kind {
                    ExprKind::ArrayAccess(aa) => match (&aa.array.kind, aa.index.as_ref()) {
                        (ExprKind::Variable(name), Some(idx)) => {
                            literal_array_key_of_kind(&idx.kind).and_then(|key| {
                                let base = ctx.get_var(name.trim_start_matches('$'));
                                definite_key_state(&base, &key)
                            })
                        }
                        _ => None,
                    },
                    _ => None,
                };
                let lhs_ty = self.with_existence_check(|ea| ea.analyze(&a.target, ctx));
                // Taint mirrors the same three-way split as the type merge
                // below: a definite-absent/undefined target takes exactly
                // the RHS, a definite-present one keeps its OLD value
                // untouched (no taint change either), and an uncertain one
                // could end up as either — sticky, same as the arithmetic
                // arm. Computed before `merged` so matching against
                // `literal_offset_state` here doesn't fight its later
                // by-value match (`Type` isn't `Copy`).
                let should_taint = if is_undefined_var
                    || matches!(literal_offset_state, Some(DefiniteKeyState::Absent))
                {
                    Some(rhs_taint)
                } else if matches!(literal_offset_state, Some(DefiniteKeyState::Present(_))) {
                    None
                } else {
                    Some(rhs_taint | current_target_taint(&a.target, ctx, self.db, &self.file))
                };
                let merged = if is_undefined_var
                    || matches!(literal_offset_state, Some(DefiniteKeyState::Absent))
                {
                    rhs_ty.clone()
                } else if let Some(DefiniteKeyState::Present(ty)) = literal_offset_state {
                    ty
                } else {
                    Type::merge(&lhs_ty.remove_null(), &rhs_ty)
                };
                // Route through assign_to_target (not just the simple-variable case) so
                // property/array targets are also narrowed — e.g. `$this->x ??= 'y'`
                // should leave $this->x non-null afterwards, not just plain `$x ??= 'y'`.
                self.assign_to_target(&a.target, merged.clone(), ctx, expr_span);
                if let Some(should_taint) = should_taint {
                    apply_compound_assign_taint(&a.target, should_taint, ctx, self.db, &self.file);
                }
                merged
            }
            _ => {
                if let Some(var_name) = extract_simple_var(&a.target) {
                    // Compound assignment reads the LHS before writing — mark old write consumed.
                    ctx.mark_consumed(var_name);
                    ctx.set_var(var_name, Type::mixed());
                    let (line, col_start) = self.offset_to_line_col(a.target.span.start);
                    let (line_end, col_end) = self.offset_to_line_col(a.target.span.end);
                    ctx.record_var_location(var_name, line, col_start, line_end, col_end);
                }
                Type::mixed()
            }
        }
    }

    /// Purity/immutability checks for writing to a property, shared between a
    /// plain `$obj->prop = x` assignment and a mutation reached through a
    /// non-assignment write path on the same property (array-index write,
    /// `unset()`) that resolves to the same receiver+property but doesn't go
    /// through `assign_to_target`'s own `PropertyAccess` arm.
    /// After `$obj->prop['k'] = $v` on a shape-typed property, `k` is definitely set to `$v`.
    fn refine_property_shape_write(
        &self,
        pa: &php_ast::owned::PropertyAccessExpr,
        prop_ty: &Type,
        key: &mir_types::ArrayKey,
        value: &Type,
        ctx: &mut FlowState,
    ) {
        let (Some(obj_key), Some(prop_name)) = (
            crate::narrowing::chained_prop_receiver_key(&pa.object)
                .filter(|k| crate::narrowing::receiver_key_is_stable(ctx, k, self.db)),
            extract_string_from_expr(&pa.property),
        ) else {
            return;
        };
        let fits_existing = !prop_ty.types.is_empty()
            && prop_ty.types.iter().all(|a| match a {
                Atomic::TKeyedArray { properties, .. } => properties
                    .get(key)
                    .is_some_and(|p| crate::subtype::is_subtype(self.db, value, &p.ty)),
                _ => false,
            });
        if !fits_existing {
            // A narrowed shape must not outlive a write that adds or retypes a key.
            if ctx.get_prop_refined(&obj_key, &prop_name).is_some() {
                match super::helpers::insert_keyed_value(prop_ty, key, value) {
                    Some(updated) => ctx.set_prop_refined(&obj_key, &prop_name, updated),
                    None => ctx.clear_prop_refined(&obj_key, &prop_name),
                }
            }
            return;
        }
        if let Some(updated) =
            super::helpers::set_nested_keyed_value(prop_ty, std::slice::from_ref(key), value)
        {
            ctx.set_prop_refined(&obj_key, &prop_name, updated);
        }
    }

    /// After `$obj->prop[...] = $v` on a nullable array property, the write created the array.
    fn refine_property_vivified(
        &self,
        pa: &php_ast::owned::PropertyAccessExpr,
        ctx: &mut FlowState,
    ) {
        let (Some(obj_key), Some(prop_name)) = (
            crate::narrowing::chained_prop_receiver_key(&pa.object)
                .filter(|k| crate::narrowing::receiver_key_is_stable(ctx, k, self.db)),
            extract_string_from_expr(&pa.property),
        ) else {
            return;
        };
        let current = crate::narrowing::resolve_prop_current_type(
            ctx, &obj_key, &prop_name, self.db, &self.file,
        );
        if !current.is_nullable() {
            return;
        }
        let array_ty = current.remove_null();
        if !array_ty.types.is_empty() && array_ty.types.iter().all(Atomic::is_array) {
            ctx.set_prop_refined(&obj_key, &prop_name, array_ty);
        }
    }

    pub(crate) fn check_property_write_purity(
        &mut self,
        pa: &php_ast::owned::PropertyAccessExpr,
        ctx: &FlowState,
        span: Span,
    ) {
        // `$this->cache->v = 5` (a chained, non-`$this`-literal receiver)
        // still mutates state reachable from `$this`/a parameter, same as a
        // direct `$this->prop = x` — walk through any nested property-access
        // chain to find the root variable, instead of only matching when
        // `pa.object` IS that bare variable.
        if let Some(recv_name) = root_receiver_var(&pa.object) {
            // A dynamic property name (`$this->$prop = x`) can't be resolved
            // to a specific property, but the write still mutates SOME
            // property of the receiver — falling back to the property
            // expression's own source text (`$prop`) as a display name keeps
            // the check firing instead of silently no-oping just because the
            // exact name is unknown.
            let prop_display = extract_string_from_expr(&pa.property)
                .or_else(|| crate::parser::span_text(self.source, pa.property.span));
            if let Some(prop_name) = prop_display {
                self.check_property_write_purity_by_name(recv_name, &prop_name, ctx, span);
            }
        }
        // Cross-class immutable write: a write to a non-`$this` receiver of
        // an immutable-tagged class is forbidden from ANY caller, not just
        // when reached through a plain `$obj->prop = x` assignment — an
        // array-index write, `++`/`--`, a by-ref call argument, or a by-ref
        // `foreach` over the same property all mutate it identically, but
        // only the plain-assignment arm ever ran this check.
        let is_this_receiver = matches!(
            &pa.object.kind,
            ExprKind::Variable(n) if &**n == "this"
        );
        // A write through a variable directly holding a fresh `clone $this`
        // (the standard immutable "wither" idiom: clone, mutate the clone,
        // return it) isn't an externally-visible mutation — the clone is a
        // new, unaliased object nothing else can observe yet, unlike a write
        // reached through a parameter or another already-shared reference.
        let is_cloned_local_receiver = matches!(
            &pa.object.kind,
            ExprKind::Variable(n) if ctx.is_cloned_local(n)
        );
        if !is_this_receiver && !is_cloned_local_receiver {
            // Same dynamic-name fallback as the purity check above — a
            // `$b->$prop = x` write on an immutable-tagged receiver is
            // exactly as externally-visible a mutation as the literal-name
            // form, even though the specific property can't be named.
            let prop_display = extract_string_from_expr(&pa.property)
                .or_else(|| crate::parser::span_text(self.source, pa.property.span));
            if let Some(prop_name) = prop_display {
                if let Some(obj_ty) =
                    resolve_chained_receiver_type(&pa.object, ctx, self.db, &self.file)
                {
                    for atomic in &obj_ty.types {
                        if let Atomic::TNamedObject { fqcn, .. }
                        | Atomic::TSelf { fqcn }
                        | Atomic::TStaticObject { fqcn }
                        | Atomic::TParent { fqcn } = atomic
                        {
                            if crate::db::class_is_immutable(self.db, fqcn.as_ref()) {
                                let receiver =
                                    crate::parser::span_text(self.source, pa.object.span)
                                        .unwrap_or_else(|| "the receiver".to_string());
                                self.emit(
                                    IssueKind::ImmutablePropertyModification {
                                        receiver,
                                        property: prop_name.clone(),
                                    },
                                    Severity::Warning,
                                    span,
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    /// A write outside the scope an asymmetric `private(set)` / `protected(set)` allows.
    fn set_visibility_violated(
        &self,
        prop: &mir_codebase::definitions::PropertyDef,
        owner: &str,
        prop_name: &str,
        ctx: &FlowState,
    ) -> bool {
        prop.set_visibility
            .is_some_and(|vis| self.property_inaccessible(vis, owner, prop_name, ctx))
    }

    /// Before 8.6 writing a property of a constant's object is the parser's
    /// `temporary-expression-write` compile error.
    fn is_constant_write_compile_error(&self, object: &php_ast::owned::Expr) -> bool {
        let mut object = object;
        while let ExprKind::Parenthesized(inner) = &object.kind {
            object = inner;
        }
        let constant = match &object.kind {
            ExprKind::ClassConstAccess(access) => !matches!(
                &access.member.kind,
                ExprKind::Identifier(m) if m.eq_ignore_ascii_case("class")
            ),
            ExprKind::ClassConstAccessDynamic { .. } => true,
            _ => false,
        };
        constant && crate::db::db_php_version(self.db) < crate::php_version::PhpVersion::new(8, 6)
    }

    /// `$var->prop[] = …` / `&$var->prop` create the property before reading it.
    fn check_dynamic_property_write_base(
        &mut self,
        pa: &php_ast::owned::PropertyAccessExpr,
        ctx: &mut FlowState,
        span: Span,
    ) {
        let ExprKind::Variable(var) = &pa.object.kind else {
            return;
        };
        let Some(prop_name) = extract_string_from_expr(&pa.property) else {
            return;
        };
        let obj_ty =
            crate::expr::objects::rebind_self_static_parent_atom_only(ctx.get_var(var.as_ref()));
        self.check_dynamic_property_write(&obj_ty, &prop_name, &pa.object, ctx, span);
    }

    fn check_dynamic_property_write(
        &mut self,
        obj_ty: &Type,
        prop_name: &str,
        object: &Expr,
        ctx: &mut FlowState,
        span: Span,
    ) {
        if obj_ty.is_mixed() || self.is_constant_write_compile_error(object) {
            return;
        }
        let named: Vec<mir_types::Name> = obj_ty
            .types
            .iter()
            .filter_map(|atomic| match atomic {
                Atomic::TNamedObject { fqcn, .. } => Some(*fqcn),
                _ => None,
            })
            .collect();
        let undeclared: Vec<mir_types::Name> = named
            .iter()
            .copied()
            .filter(|fqcn| {
                crate::db::find_property_in_chain(
                    self.db,
                    crate::db::Fqcn::interned(self.db, *fqcn),
                    prop_name,
                )
                .is_none()
            })
            .collect();
        // `A|B` where only `B` declares the property is not a known creation.
        if undeclared.len() < named.len() {
            return;
        }
        // A created property exists from then on, for reads and later writes alike.
        let guard = crate::narrowing::extract_expr_guard_key(object, ctx, self.db, &self.file)
            .map(|key| (key, std::sync::Arc::from(prop_name)));
        if guard
            .as_ref()
            .is_some_and(|g| ctx.property_exists_guards.contains(g))
        {
            return;
        }
        let mut created = false;
        for fqcn in undeclared {
            created |= self.check_dynamic_property_creation(fqcn.as_ref(), prop_name, span);
        }
        if let Some(guard) = guard.filter(|_| created) {
            ctx.property_exists_guards.insert(guard);
        }
    }

    /// `clone($obj, ['prop' => $value])` writes each literal key on the copy like `$copy->prop = $value`.
    pub(crate) fn check_clone_with_properties(
        &mut self,
        obj_ty: &Type,
        props_ty: &Type,
        span: Span,
    ) {
        let [Atomic::TNamedObject { fqcn, type_params }] = obj_ty.types.as_slice() else {
            return;
        };
        let [Atomic::TKeyedArray { properties, .. }] = props_ty.types.as_slice() else {
            return;
        };
        if !type_params.is_empty() || !crate::db::class_exists(self.db, fqcn) {
            return;
        }
        let here = crate::db::Fqcn::interned(self.db, *fqcn);
        for (key, value) in properties.iter() {
            let mir_types::ArrayKey::String(prop_name) = key else {
                continue;
            };
            let Some((_, prop_def)) = crate::db::find_property_in_chain(self.db, here, prop_name)
            else {
                self.check_dynamic_property_creation(fqcn.as_ref(), prop_name, span);
                continue;
            };
            let (Some(prop_ty), ty) = (prop_def.ty.as_deref(), &value.ty) else {
                continue;
            };
            if prop_ty.is_mixed_not_template()
                || ty.is_mixed_not_template()
                || prop_ty.contains(|t| matches!(t, Atomic::TTemplateParam { .. }))
            {
                continue;
            }
            let mut compat_ty = prop_ty.clone();
            if !prop_def.has_native_type {
                compat_ty.add_type(Atomic::TNull);
            }
            if property_assign_compatible(ty, &compat_ty, self.db)
                || crate::call::stringable_coercion_ok(ty, prop_ty, self)
            {
                continue;
            }
            if is_property_type_coercion(ty, prop_ty, self.db) {
                self.emit(
                    IssueKind::PropertyTypeCoercion {
                        property: prop_name.to_string(),
                        expected: prop_ty.to_string(),
                        actual: ty.to_string(),
                    },
                    Severity::Info,
                    span,
                );
            } else if let Some(kind) =
                partial_property_assignment(ty, &compat_ty, prop_name, prop_ty, self.db)
            {
                let severity = kind.default_severity();
                self.emit(kind, severity, span);
            } else {
                self.emit(
                    IssueKind::InvalidPropertyAssignment {
                        property: prop_name.to_string(),
                        expected: prop_ty.to_string(),
                        actual: ty.to_string(),
                    },
                    Severity::Warning,
                    span,
                );
            }
        }
    }

    /// A write to a property `fqcn` does not declare: deprecated from 8.2, an `Error` on
    /// enums and readonly classes. Returns whether the write creates the property.
    fn check_dynamic_property_creation(&mut self, fqcn: &str, prop_name: &str, span: Span) -> bool {
        let here = crate::db::Fqcn::from_str(self.db, fqcn);
        let fatal = match crate::db::find_class_like(self.db, here) {
            Some(crate::db::ClassLike::Enum(_)) => true,
            // A subclass of a strict built-in class only gets the deprecation.
            Some(crate::db::ClassLike::Class(c)) => {
                c.is_readonly
                    || (c.is_final
                        && NO_DYNAMIC_PROPERTIES
                            .iter()
                            .any(|strict| strict.eq_ignore_ascii_case(fqcn)))
            }
            _ => return false,
        };
        if crate::db::find_method_in_chain(self.db, here, "__set").is_some()
            || crate::db::has_unknown_ancestor(self.db, fqcn)
            || self.class_property_from_plugin(fqcn, prop_name).is_some()
        {
            return false;
        }
        let ancestors = crate::db::class_ancestors_by_fqcn(self.db, here);
        let ancestor_classes = || {
            ancestors.iter().filter_map(|ancestor| {
                match crate::db::find_class_like(
                    self.db,
                    crate::db::Fqcn::from_str(self.db, ancestor),
                ) {
                    Some(crate::db::ClassLike::Class(c)) => Some(c),
                    _ => None,
                }
            })
        };
        // A `@mixin` class forwards members through magic the collector cannot see.
        if ancestor_classes().any(|c| !c.mixins.is_empty()) {
            return true;
        }
        if !fatal
            && (self.php_version < crate::php_version::PhpVersion::new(8, 2)
                || crate::db::allows_dynamic_properties(self.db, fqcn))
        {
            return true;
        }
        let (class, property) = (fqcn.to_string(), prop_name.to_string());
        if fatal {
            self.emit(
                IssueKind::InvalidDynamicProperty { class, property },
                Severity::Error,
                span,
            );
        } else {
            self.emit(
                IssueKind::DynamicPropertyCreation { class, property },
                Severity::Info,
                span,
            );
        }
        true
    }

    /// Like `check_property_write_purity`, but takes the receiver/property as
    /// plain strings instead of requiring a real `PropertyAccessExpr` AST
    /// node — lets a write reached through a local variable ref-aliased to
    /// a property (`$x =& $this->prop; $x = 5;`) reuse the same gate without
    /// synthesizing a fake node.
    /// `++`/`--`, `unset()`, and an array-index write through a property
    /// base (`$this->items[] = x`) never go through `assign_to_target`'s own
    /// `PropertyAccess` arm, which is the ONLY place a plain `=`/compound-op
    /// write's readonly violation is caught, so they enforce `@readonly`
    /// here. Walks a chained receiver
    /// (`$this->cache->v`) via `resolve_chained_receiver_type`, mirroring
    /// `check_property_write_purity`'s own chain-walk — a fresh
    /// `self.analyze(&pa.object, ...)` here would re-run (and double-report)
    /// whatever reference/diagnostic recording already happened when the
    /// surrounding read of the operand ran.
    /// None of these three write shapes can legally be a property's first
    /// (initializing) write — they all read the current value first (an
    /// implicit read for `++`/array-append, an explicit one for a keyed
    /// array write/unset) — so unlike the plain-assignment case, only `unset()`
    /// of an uninitialized property is allowed in the declaring scope.
    /// `is_offset_write` marks an array-index write/unset THROUGH the
    /// property (`$this->prop[$k] = v`, `unset($this->prop[$k])`) rather than
    /// a write to the property itself. When the property holds an
    /// `ArrayAccess`-implementing object, that shape dispatches to
    /// `offsetSet`/`offsetUnset` on the already-held object — a method call,
    /// not a reassignment of the property binding — so it's legal even
    /// though the property is readonly (PHP-verified live). A plain array
    /// value has no such indirection: indexing into it always mutates the
    /// property's own contents, so the check still applies there.
    pub(crate) fn check_property_readonly_write(
        &mut self,
        pa: &php_ast::owned::PropertyAccessExpr,
        ctx: &FlowState,
        span: Span,
        is_offset_write: bool,
        unset: bool,
    ) {
        let Some(prop_name) = extract_string_from_expr(&pa.property) else {
            return;
        };
        let Some(obj_ty) = resolve_chained_receiver_type(&pa.object, ctx, self.db, &self.file)
        else {
            return;
        };
        for atomic in &obj_ty.types {
            if let Atomic::TNamedObject { fqcn, .. }
            | Atomic::TSelf { fqcn }
            | Atomic::TStaticObject { fqcn }
            | Atomic::TParent { fqcn } = atomic
            {
                let db = self.db;
                if let Some((owner, prop_def)) = crate::db::find_property_in_chain(
                    db,
                    crate::db::Fqcn::from_str(db, fqcn.as_ref()),
                    &prop_name,
                ) {
                    let dispatches_to_offset_method = is_offset_write
                        && prop_def.ty.as_deref().is_some_and(|ty| {
                            ty.types.iter().any(|a| {
                                matches!(a, Atomic::TNamedObject { fqcn, .. }
                                    if crate::expr::arrays::implements_array_access(db, fqcn))
                            })
                        });
                    if !dispatches_to_offset_method
                        && self.set_visibility_violated(&prop_def, &owner, &prop_name, ctx)
                    {
                        self.emit(
                            IssueKind::InaccessibleProperty {
                                class: owner.to_string(),
                                property: prop_name.clone(),
                            },
                            Severity::Error,
                            span,
                        );
                    }
                    // The declaring class may unset an uninitialized native readonly property.
                    let unset_in_declaring_scope = unset
                        && !is_offset_write
                        && prop_def.has_native_readonly
                        && ctx.self_fqcn.as_deref().is_some_and(|self_cls| {
                            self_cls.eq_ignore_ascii_case(fqcn.as_ref())
                                && crate::db::property_in_own_composition(
                                    db,
                                    crate::db::Fqcn::from_str(db, fqcn.as_ref()),
                                    &prop_name,
                                )
                        });
                    // A docblock-readonly property may still be built up in its own constructor.
                    let docblock_readonly_in_constructor = !prop_def.has_native_readonly
                        && ctx.inside_constructor
                        && ctx
                            .self_fqcn
                            .as_deref()
                            .is_some_and(|self_cls| self_cls.eq_ignore_ascii_case(owner.as_ref()));
                    if prop_def.is_readonly
                        && !dispatches_to_offset_method
                        && !unset_in_declaring_scope
                        && !docblock_readonly_in_constructor
                    {
                        self.emit(
                            IssueKind::ReadonlyPropertyAssignment {
                                class: readonly_error_class(db, fqcn.as_ref(), &owner),
                                property: prop_name.clone(),
                                unset: unset && !is_offset_write,
                            },
                            Severity::Error,
                            span,
                        );
                    }
                }
            }
        }
    }

    /// Offset write/unset through a static property (`Foo::$items[] = x`);
    /// an `ArrayAccess` value dispatches to `offsetSet`, so it is exempt.
    pub(crate) fn check_static_prop_offset_write_visibility(
        &mut self,
        fqcn: &str,
        prop_name: &str,
        ctx: &FlowState,
        span: Span,
    ) {
        let db = self.db;
        let Some((owner, prop_def)) =
            crate::db::find_property_in_chain(db, crate::db::Fqcn::from_str(db, fqcn), prop_name)
        else {
            return;
        };
        let dispatches_to_offset_method = prop_def.ty.as_deref().is_some_and(|ty| {
            ty.types.iter().any(|a| {
                matches!(a, Atomic::TNamedObject { fqcn, .. }
                    if crate::expr::arrays::implements_array_access(db, fqcn))
            })
        });
        if !dispatches_to_offset_method
            && self.set_visibility_violated(&prop_def, &owner, prop_name, ctx)
        {
            self.emit(
                IssueKind::InaccessibleProperty {
                    class: owner.to_string(),
                    property: prop_name.to_string(),
                },
                Severity::Error,
                span,
            );
        }
    }

    /// Remember how `value` got source data into a static property, unless the property already
    /// holds an earlier write's.
    fn record_static_prop_trail(
        &self,
        name: mir_types::Name,
        value: &Expr,
        target: &Expr,
        taint: Taint,
        ctx: &mut FlowState,
    ) {
        let source = taint.concrete();
        if source.is_empty() || ctx.taint_trails.contains_key(&name) {
            return;
        }
        let trail = crate::taint::taint_trail(value, source, ctx, self.db, &self.file, self.source);
        if !trail.is_empty() {
            let trail = crate::taint::extend_trail(trail, target, self.source);
            std::sync::Arc::make_mut(&mut ctx.taint_trails).insert(name, trail);
        }
    }

    /// A by-ref call argument that's a property (`array_push($this->items,
    /// $n)`, `sort($this->items)`) mutates that property exactly as much as
    /// an explicit `$this->items = …` write would — but every by-ref
    /// write-back site only ever matched `ExprKind::Variable` for the output
    /// type, silently skipping (never even reading) a property argument, so
    /// passing one by reference bypassed purity/immutability/readonly
    /// checking entirely. A no-op for any other argument shape (the common
    /// `ExprKind::Variable` case is already handled by each write-back site
    /// itself).
    pub(crate) fn check_byref_arg_purity(&mut self, arg_expr: &Expr, ctx: &FlowState, span: Span) {
        // `sort($this->cache['x']['y'])` — any depth of array-index-into-
        // property nesting mutates that property's contents exactly as much
        // as a direct property argument (`sort($this->cache)`) does. Unwrap
        // every `ArrayAccess` level (not just one) down to the real base
        // before checking it, mirroring `assign_to_target`'s own base-walk
        // loop for a plain nested-index write.
        let mut base = arg_expr;
        while let ExprKind::ArrayAccess(aa) = &base.kind {
            base = &aa.array;
        }
        match &base.kind {
            ExprKind::PropertyAccess(pa) => {
                self.check_property_write_purity(pa, ctx, span);
                self.check_property_readonly_write(pa, ctx, span, false, false);
            }
            // `array_push(self::$queue, $x)` — a static-property by-ref
            // argument mutates that property exactly as much as
            // `self::$queue = …` would.
            ExprKind::StaticPropertyAccess(spa) => {
                self.check_static_prop_byref_purity(spa, ctx, span);
            }
            // A bare variable base covers every mutation shape that reuses
            // this function for a plain by-ref PARAMETER or superglobal
            // (`++`/`--` and `foreach (&$v)`, both routed here by their own
            // call sites, plus a direct by-ref call argument like
            // `sort($items)`), like the property/static-property arms above.
            ExprKind::Variable(name) => {
                self.check_var_write_purity(name.trim_start_matches('$'), ctx, span);
            }
            _ => {}
        }
    }

    /// Purity/mutation-free check for a bare variable mutated OUTSIDE the
    /// plain `$x = value` assignment shape (`assign_to_target`'s own
    /// `Variable` arm already covers that one) — a `.=` fast path, a
    /// by-ref call argument/`++`/`--`/`foreach(&$v)` (via
    /// `check_byref_arg_purity`), or an `unset()` all mutate a by-ref
    /// PARAMETER or a superglobal exactly as much as a plain overwrite does.
    pub(crate) fn check_var_write_purity(&mut self, name: &str, ctx: &FlowState, span: Span) {
        if !(ctx.is_in_pure_fn
            || ctx.is_in_immutable_method
            || ctx.is_in_external_mutation_free_method)
        {
            return;
        }
        let name_sym = mir_types::Name::from(name);
        let is_real_byref_param =
            ctx.byref_param_names.contains(&name_sym) && ctx.param_names.contains(&name_sym);
        if is_real_byref_param {
            if ctx.is_in_pure_fn || ctx.is_in_immutable_method {
                self.emit(
                    IssueKind::ImpureByRefAssignment {
                        variable: name.to_string(),
                    },
                    Severity::Warning,
                    span,
                );
            }
        } else if crate::util::is_superglobal_name(name) {
            self.emit(
                IssueKind::ImpureGlobalVariable {
                    variable: name.to_string(),
                },
                Severity::Warning,
                span,
            );
        } else if ctx.byref_param_names.contains(&name_sym)
            && (ctx.is_in_immutable_method || ctx.is_in_external_mutation_free_method)
        {
            // A plain `global $x;`-declared variable mutated via `.=`/
            // `++`/`--`/`unset()`/a by-ref call argument — the same
            // externally-visible write @mutation-free/@external-mutation-
            // free forbid for a plain `$x = value` overwrite (see
            // `assign_to_target`'s identical `else if` branch).
            self.emit(
                IssueKind::ImpureGlobalVariable {
                    variable: name.to_string(),
                },
                Severity::Warning,
                span,
            );
        } else if ctx.static_var_names.contains(&name_sym)
            && !ctx.is_in_pure_fn
            && (ctx.is_in_immutable_method || ctx.is_in_external_mutation_free_method)
        {
            // A `static $var` mutated via `.=`/`++`/`--`/`unset()`/a by-ref
            // call argument — the same persistent cross-call state a plain
            // `$n = value` overwrite mutates (see `assign_to_target`'s
            // identical `else if` branch). Under @pure the declaration site
            // already reported it.
            self.emit(
                IssueKind::ImpureStaticVariable {
                    variable: name.to_string(),
                },
                Severity::Warning,
                span,
            );
        }
    }

    /// Purity/readonly checks for a static property mutated via a by-ref
    /// call argument (`array_push(self::$queue, $x)`, `sort(Bag::$items)`)
    /// — mirrors the plain `self::$prop = …` write arm's own inline checks
    /// (`ImpureStaticPropertyAssignment` + readonly lookup), which this
    /// by-ref path never reached at all.
    fn check_static_prop_byref_purity(
        &mut self,
        spa: &php_ast::owned::StaticAccessExpr,
        ctx: &FlowState,
        span: Span,
    ) {
        let Some((fqcn, prop_name)) = resolve_static_prop_target(spa, ctx, self.db, &self.file)
        else {
            return;
        };
        // A static property is shared external state exactly like a global
        // variable — @mutation-free ("nothing external") forbids writing it
        // just as much as @pure does, not just a $this-property write.
        if ctx.is_in_pure_fn || ctx.is_in_immutable_method {
            self.emit(
                IssueKind::ImpureStaticPropertyAssignment {
                    class: fqcn.to_string(),
                    property: prop_name.clone(),
                },
                Severity::Warning,
                span,
            );
        }
        let here = crate::db::Fqcn::from_str(self.db, fqcn.as_ref());
        if let Some((owner, prop_def)) =
            crate::db::find_property_in_chain(self.db, here, &prop_name)
        {
            if prop_def.is_readonly {
                self.emit(
                    IssueKind::ReadonlyPropertyAssignment {
                        class: owner.to_string(),
                        property: prop_name.clone(),
                        unset: false,
                    },
                    Severity::Error,
                    span,
                );
            }
            if self.set_visibility_violated(&prop_def, &owner, &prop_name, ctx) {
                self.emit(
                    IssueKind::InaccessibleProperty {
                        class: owner.to_string(),
                        property: prop_name,
                    },
                    Severity::Error,
                    span,
                );
            }
        }
    }

    pub(crate) fn check_property_write_purity_by_name(
        &mut self,
        recv_name: &str,
        prop_name: &str,
        ctx: &FlowState,
        span: Span,
    ) {
        let recv_stripped = recv_name.trim_start_matches('$');
        // Purity check: assigning to a parameter's property in a @pure function.
        if ctx.is_in_pure_fn
            && ctx
                .param_names
                .contains(&mir_types::Name::from(recv_stripped))
        {
            self.emit(
                IssueKind::ImpurePropertyAssignment {
                    property: prop_name.to_string(),
                },
                Severity::Warning,
                span,
            );
        }
        // External-mutation-free check: assigning to a parameter's property in
        // a @psalm-external-mutation-free method or an immutable constructor is forbidden.
        if (ctx.is_in_external_mutation_free_method || ctx.is_in_immutable_ctor)
            && recv_stripped != "this"
            && ctx
                .param_names
                .contains(&mir_types::Name::from(recv_stripped))
        {
            self.emit(
                IssueKind::ImpurePropertyAssignment {
                    property: prop_name.to_string(),
                },
                Severity::Warning,
                span,
            );
        }
        // Immutability check: assigning to $this->prop in a @psalm-immutable class.
        if ctx.is_in_immutable_method && recv_stripped == "this" && !ctx.in_state_rebuild_hook() {
            self.emit(
                IssueKind::ImmutablePropertyModification {
                    receiver: "$this".to_string(),
                    property: prop_name.to_string(),
                },
                Severity::Warning,
                span,
            );
        }
        // A property write through a `global`-held object receiver
        // (`global $registry; $registry->count = 5;`) is exactly as much
        // external-state mutation as writing the global variable itself —
        // the `param_names`-only checks above never cover a global-declared
        // receiver, which is tracked in `byref_param_names` instead (see
        // `assign_to_target`'s identical variable-write distinction).
        let recv_sym = mir_types::Name::from(recv_stripped);
        if (ctx.is_in_immutable_method || ctx.is_in_external_mutation_free_method)
            && !ctx.param_names.contains(&recv_sym)
            && ctx.byref_param_names.contains(&recv_sym)
        {
            self.emit(
                IssueKind::ImpurePropertyAssignment {
                    property: prop_name.to_string(),
                },
                Severity::Warning,
                span,
            );
        }
    }

    pub(crate) fn assign_to_target(
        &mut self,
        target: &Expr,
        ty: Type,
        ctx: &mut FlowState,
        span: Span,
    ) {
        match &target.kind {
            ExprKind::Variable(name) => {
                let name_str = name.trim_start_matches('$').to_string();
                let name_sym = mir_types::Name::from(name_str.as_str());
                // Purity check: a bare (whole-array) superglobal write
                // (`$_SESSION = [];`) reaches the same external mutable
                // state as `$_SESSION['x'] = ...`; the indexed-write shape
                // is already checked in this same match a few arms up
                // (ArrayAccess), this is its whole-array-overwrite sibling.
                if (ctx.is_in_pure_fn || ctx.is_in_immutable_method)
                    && crate::util::is_superglobal_name(&name_str)
                {
                    self.emit(
                        IssueKind::ImpureGlobalVariable {
                            variable: name_str.clone(),
                        },
                        Severity::Warning,
                        span,
                    );
                }
                if ty.is_mixed_not_template() && name_str != "this" {
                    self.emit(
                        IssueKind::MixedAssignment {
                            var: name_str.clone(),
                        },
                        Severity::Info,
                        span,
                    );
                }
                // Lets hover/go-to-definition work on a plain-assignment write
                // target ($x = ... / list()/array-destructuring targets), as on
                // the read side (analyze_variable) and the property write below.
                self.record_symbol(
                    target.span,
                    crate::symbol::ReferenceKind::Variable(std::sync::Arc::from(name_str.as_str())),
                    ty.clone(),
                );
                if let Some((array, key)) = ctx
                    .element_ref(&name_str)
                    .filter(|(array, _)| ctx.var_is_defined(array.as_str()))
                {
                    let current = ctx.get_var(array.as_str());
                    let updated = match key {
                        Some(key) => {
                            let key = key.as_str().parse::<i64>().map_or_else(
                                |_| mir_types::ArrayKey::String(std::sync::Arc::from(key.as_str())),
                                mir_types::ArrayKey::Int,
                            );
                            super::helpers::widen_array_with_value_and_key(
                                &current,
                                &ty,
                                &Type::array_key(),
                                Some(&key),
                                ctx.inside_loop,
                                None,
                            )
                        }
                        None => super::helpers::widen_existing_elements(&current, &ty),
                    };
                    ctx.set_var(array.as_str(), updated);
                }
                ctx.set_var(&name_str, ty);
                let (line, col_start) = self.offset_to_line_col(target.span.start);
                let (line_end, col_end) = self.offset_to_line_col(target.span.end);
                if ctx.byref_param_names.contains(&name_sym) {
                    // A by-ref parameter write mutates caller-visible state
                    // through the reference — a side effect @pure forbids,
                    // same as a global/static-variable write. Also gate on
                    // param_names: byref_param_names is shared with `global`
                    // declarations (see the write-tracking comment below),
                    // which already have their own, declaration-site-only
                    // ImpureGlobalVariable check — a real byref PARAMETER is
                    // also always in param_names, a plain `global $x;`
                    // never is.
                    let is_real_byref_param = ctx.param_names.contains(&name_sym);
                    if (ctx.is_in_pure_fn || ctx.is_in_immutable_method) && is_real_byref_param {
                        self.emit(
                            IssueKind::ImpureByRefAssignment {
                                variable: name_str.clone(),
                            },
                            Severity::Warning,
                            span,
                        );
                    } else if !is_real_byref_param
                        && (ctx.is_in_immutable_method || ctx.is_in_external_mutation_free_method)
                    {
                        // A plain `global $x;` WRITE is externally-visible
                        // mutation exactly like a static-property write —
                        // @mutation-free/@external-mutation-free forbid it
                        // even though (unlike @pure) neither flags the mere
                        // declaration/a read, since their contract is about
                        // writes, not reads.
                        self.emit(
                            IssueKind::ImpureGlobalVariable {
                                variable: name_str.clone(),
                            },
                            Severity::Warning,
                            span,
                        );
                    }
                    // Byref/global write: mark as read (externally observable) and clear
                    // any pending dead-write entry rather than creating a new one.
                    ctx.mark_read(name_sym);
                    ctx.mark_consumed(&name_str);
                } else if ctx.static_var_names.contains(&name_sym) {
                    // A `static $n;` write mutates the persistent cross-call
                    // state it holds — the same externally-visible mutation
                    // @mutation-free/@external-mutation-free forbid for a
                    // global-variable write (their contract is about writes,
                    // not reads, unlike @pure's declaration-site-only check).
                    // @pure also sets is_in_immutable_method, but its
                    // declaration-site report already covers the variable.
                    if !ctx.is_in_pure_fn
                        && (ctx.is_in_immutable_method || ctx.is_in_external_mutation_free_method)
                    {
                        self.emit(
                            IssueKind::ImpureStaticVariable {
                                variable: name_str.clone(),
                            },
                            Severity::Warning,
                            span,
                        );
                    }
                    ctx.record_var_location(&name_str, line, col_start, line_end, col_end);
                } else {
                    ctx.record_var_location(&name_str, line, col_start, line_end, col_end);
                }
            }
            ExprKind::Array(elements) => {
                let has_non_array = ty.contains(|a| matches!(a, Atomic::TFalse | Atomic::TNull));
                let has_array = ty.contains(|a| {
                    matches!(
                        a,
                        Atomic::TArray { .. }
                            | Atomic::TList { .. }
                            | Atomic::TNonEmptyArray { .. }
                            | Atomic::TNonEmptyList { .. }
                            | Atomic::TKeyedArray { .. }
                    )
                });
                if has_non_array && has_array {
                    self.emit(
                        IssueKind::PossiblyInvalidArrayOffset {
                            expected: "array".to_string(),
                            actual: format!("{ty}"),
                        },
                        Severity::Warning,
                        span,
                    );
                }
                // Value type contributed by every non-keyed atom (TArray/TList/
                // TNonEmptyArray/TNonEmptyList) in the union, merged rather than
                // taking just the first match — a heterogeneous union
                // (`array{a:int}|array<string,string>`) must not drop a
                // co-existing generic alternative's value type.
                let mut non_keyed_value_ty = Type::empty();
                let mut has_non_keyed = false;
                for a in &ty.types {
                    if let Atomic::TArray { value, .. }
                    | Atomic::TList { value }
                    | Atomic::TNonEmptyArray { value, .. }
                    | Atomic::TNonEmptyList { value } = a
                    {
                        non_keyed_value_ty.merge_with(value);
                        has_non_keyed = true;
                    }
                }
                // Destructuring a shape-typed source (`['a' => $a] = $arr` or
                // `[$a, $b] = $arr` against `array{0: int, 1: string}`) should
                // resolve each target's type from the matching per-key
                // property instead of always falling back to `mixed` — the
                // fallback above only covers the plain `TArray`/`TList` shapes.
                let mut next_int_key: i64 = 0;
                for elem in elements.iter() {
                    let key: Option<mir_types::atomic::ArrayKey> = match &elem.key {
                        Some(k) => super::helpers::literal_array_key_of_kind(&k.kind),
                        None => Some(mir_types::atomic::ArrayKey::Int(next_int_key)),
                    };
                    if elem.key.is_none() {
                        next_int_key += 1;
                    }
                    if let Some(expected) = key
                        .as_ref()
                        .and_then(|k| super::arrays::string_keys_reject(&ty, k))
                    {
                        let actual = match &key {
                            Some(mir_types::atomic::ArrayKey::Int(i)) => i.to_string(),
                            _ => String::new(),
                        };
                        self.emit(
                            IssueKind::InvalidArrayOffset { expected, actual },
                            Severity::Warning,
                            elem.value().span,
                        );
                    }
                    let elem_ty = key
                        .as_ref()
                        .and_then(|k| {
                            let mut result = Type::empty();
                            let mut found_any = false;
                            for atomic in &ty.types {
                                if let Atomic::TKeyedArray { properties, .. } = atomic {
                                    if let Some(prop) = properties.get(k) {
                                        // Same undefined-offset-then-null semantics as
                                        // plain array access (`expr/arrays.rs`) — an
                                        // optional key may be absent at runtime, so the
                                        // destructured value must include null.
                                        if prop.optional {
                                            let mut widened = prop.ty.clone();
                                            widened.add_type(Atomic::TNull);
                                            result.merge_with(&widened);
                                        } else {
                                            result.merge_with(&prop.ty);
                                        }
                                        found_any = true;
                                    }
                                }
                            }
                            if has_non_keyed {
                                result.merge_with(&non_keyed_value_ty);
                                found_any = true;
                            }
                            // Destructuring `null` or `false` gives `null` for every target.
                            if found_any && has_non_array {
                                result.add_type(Atomic::TNull);
                            }
                            found_any.then_some(result)
                        })
                        .unwrap_or_else(Type::mixed);
                    // Each destructured target gets its OWN span, not the
                    // outer destructuring statement's span: with a shared
                    // span, a diagnostic on the second+ target of
                    // `[$this->x, $this->y] = $vals;` would collide with the
                    // first's under the issue buffer's (kind, file, line,
                    // col_start) dedup key and be discarded.
                    self.assign_to_target(elem.value(), elem_ty, ctx, elem.value().span);
                }
            }
            ExprKind::PropertyAccess(pa) => {
                self.check_property_write_purity(pa, ctx, span);
                let obj_ty = self.analyze(&pa.object, ctx);
                // The checks below match only TNamedObject, so rebind a
                // self/static/parent-typed receiver (e.g. a `self $x` param)
                // to one using the atom's own already-resolved fqcn.
                let obj_ty = crate::expr::objects::rebind_self_static_parent_atom_only(obj_ty);
                let prop_name_opt = extract_string_from_expr(&pa.property);
                if prop_name_opt.is_none() {
                    self.analyze(&pa.property, ctx);
                }
                if obj_ty.is_mixed() {
                    if let Some(ref prop_name) = prop_name_opt {
                        self.emit(
                            IssueKind::MixedPropertyAssignment {
                                property: prop_name.clone(),
                            },
                            Severity::Info,
                            span,
                        );
                    }
                } else if let Some(prop_name) = prop_name_opt {
                    self.check_dynamic_property_write(&obj_ty, &prop_name, &pa.object, ctx, span);
                    for atomic in &obj_ty.types {
                        if let Atomic::TNamedObject { fqcn, type_params } = atomic {
                            // NoInterfaceProperties fires on any undeclared property
                            // write through a plain interface type, sealed or not —
                            // see the matching read-side check in expr/objects.rs.
                            if let Some(crate::db::ClassLike::Interface(iface)) =
                                crate::db::find_class_like(
                                    self.db,
                                    crate::db::Fqcn::from_str(self.db, fqcn.as_ref()),
                                )
                            {
                                if !iface.own_properties.contains_key(prop_name.as_str()) {
                                    self.emit(
                                        IssueKind::NoInterfaceProperties {
                                            property: prop_name.clone(),
                                        },
                                        Severity::Info,
                                        span,
                                    );
                                }
                                continue;
                            }
                            // Cross-class immutable writes are checked by
                            // `check_property_write_purity` at the top of this arm.
                            let db = self.db;
                            let prop_found = crate::db::find_property_in_chain(
                                db,
                                crate::db::Fqcn::interned(db, *fqcn),
                                &prop_name,
                            );
                            let prop_declaring_class =
                                prop_found.as_ref().map(|(cls, _)| cls.clone());
                            let prop_def = prop_found.map(|(_, p)| p);
                            let prop_owner = prop_declaring_class
                                .clone()
                                .unwrap_or_else(|| std::sync::Arc::from(fqcn.as_ref()));
                            // Without this, hover/go-to-definition on the property name
                            // worked on the read side (analyze_property_access) but not
                            // on a plain-assignment write target ($this->prop = ...).
                            self.record_symbol(
                                pa.property.span,
                                crate::symbol::ReferenceKind::PropertyAccess {
                                    class: prop_owner.clone(),
                                    property: std::sync::Arc::from(prop_name.as_str()),
                                },
                                prop_def
                                    .as_ref()
                                    .and_then(|p| p.ty.as_deref().cloned())
                                    .unwrap_or_else(|| ty.clone()),
                            );
                            // Without this, find-all-references on a property only found
                            // reads ($this->prop) — write targets ($this->prop = ...) were
                            // invisible, unlike the read path which also calls record_ref.
                            self.record_ref(
                                std::sync::Arc::from(format!("prop:{}::{}", prop_owner, prop_name)),
                                pa.property.span,
                            );
                            if self.pure_write_target {
                                self.record_ref(
                                    std::sync::Arc::from(format!(
                                        "propw:{}::{}",
                                        prop_owner, prop_name
                                    )),
                                    pa.property.span,
                                );
                            }
                            // Emit DeprecatedProperty if the property is deprecated
                            if let Some(ref p) = prop_def {
                                if let Some(msg) = p
                                    .deprecated
                                    .as_ref()
                                    .filter(|_| {
                                        let on_this = matches!(&pa.object.kind, ExprKind::Variable(v) if v.as_ref() == "this");
                                        !ctx.in_own_hook(on_this, &prop_owner, &prop_name)
                                    })
                                {
                                    self.emit(
                                        IssueKind::DeprecatedProperty {
                                            class: fqcn.to_string(),
                                            property: prop_name.clone(),
                                            message: Some(msg.clone()).filter(|m| !m.is_empty()),
                                        },
                                        Severity::Info,
                                        span,
                                    );
                                }
                            }
                            if let Some(p) = &prop_def {
                                if self.set_visibility_violated(p, &prop_owner, &prop_name, ctx) {
                                    self.emit(
                                        IssueKind::InaccessibleProperty {
                                            class: prop_owner.to_string(),
                                            property: prop_name.clone(),
                                        },
                                        Severity::Error,
                                        span,
                                    );
                                }
                            }
                            let readonly_default_initializes = prop_def.as_ref().is_some_and(|p| {
                                p.has_native_readonly
                                    && p.default.is_some()
                                    && crate::db::db_php_version(self.db)
                                        >= crate::php_version::PhpVersion::new(8, 6)
                            });
                            let prop_info: Option<(bool, Option<Type>, bool, bool)> =
                                prop_def.map(|p| {
                                    (
                                        p.is_readonly,
                                        p.ty.as_deref().cloned(),
                                        p.has_native_type,
                                        p.has_native_readonly,
                                    )
                                });
                            if let Some((
                                is_readonly,
                                prop_ty,
                                prop_has_native_type,
                                has_native_readonly,
                            )) = prop_info
                            {
                                // PHP 8.1: native readonly (keyword) properties may be initialized
                                // from any method of the declaring class, not just the constructor.
                                // @readonly docblock annotations are advisory and do not get this
                                // exemption. A trait-contributed property counts as part of the
                                // *consuming* class's own scope (PHP copy-paste semantics), so this
                                // checks own composition rather than comparing declaring-class
                                // strings — `find_property_in_chain` reports a trait's own FQCN as
                                // the "declaring class", which would otherwise never match self_fqcn.
                                let in_declaring_scope =
                                    ctx.self_fqcn.as_deref().is_some_and(|self_cls| {
                                        self_cls.eq_ignore_ascii_case(fqcn.as_ref())
                                            && crate::db::property_in_own_composition(
                                                self.db,
                                                crate::db::Fqcn::interned(self.db, *fqcn),
                                                &prop_name,
                                            )
                                    });
                                let in_allowed_readonly_scope = (has_native_readonly
                                    || ctx.inside_constructor)
                                    && in_declaring_scope;
                                if is_readonly
                                    && !in_allowed_readonly_scope
                                    && !self.is_constant_write_compile_error(&pa.object)
                                {
                                    self.emit(
                                        IssueKind::ReadonlyPropertyAssignment {
                                            class: readonly_error_class(
                                                self.db,
                                                fqcn.as_ref(),
                                                &prop_owner,
                                            ),
                                            property: prop_name.clone(),
                                            unset: false,
                                        },
                                        Severity::Error,
                                        span,
                                    );
                                } else if is_readonly && in_allowed_readonly_scope {
                                    // A second write to the same readonly property within
                                    // the scope PHP otherwise allows initializing it is
                                    // still a runtime error ("cannot modify readonly
                                    // property ... once initialized") — only the FIRST
                                    // write in that scope is legal.
                                    if let ExprKind::Variable(obj_var) = &pa.object.kind {
                                        // From 8.6 a default initializes the property; only
                                        // `__clone` may reinitialize it.
                                        let initialized_by_default = readonly_default_initializes
                                            && obj_var.as_ref() == "this"
                                            && ctx.current_method_name.as_deref().is_some_and(
                                                |m| !m.eq_ignore_ascii_case("__clone"),
                                            );
                                        if initialized_by_default
                                            || ctx.is_readonly_initialized(
                                                obj_var.as_ref(),
                                                &prop_name,
                                            )
                                        {
                                            self.emit(
                                                IssueKind::ReadonlyPropertyAlreadyInitialized {
                                                    class: prop_owner.to_string(),
                                                    property: prop_name.clone(),
                                                },
                                                Severity::Error,
                                                span,
                                            );
                                        } else {
                                            ctx.mark_readonly_initialized(
                                                obj_var.as_ref(),
                                                &prop_name,
                                            );
                                        }
                                    }
                                }
                                if let Some(prop_ty) = &prop_ty {
                                    // `is_mixed_not_template` (not `is_mixed`): a bare
                                    // `@template T` property type reports `is_mixed() ==
                                    // true` (unconstrained templates default to a `mixed`
                                    // bound), which would skip this check for every generic
                                    // property before its template arg is even considered.
                                    if !prop_ty.is_mixed_not_template()
                                        && !ty.is_mixed_not_template()
                                    {
                                        // Collect all template param names in scope: class-level
                                        // (from the receiver's class) and method-level.
                                        let class_tp_names: FxHashSet<mir_types::Name> =
                                            crate::db::class_template_params(
                                                self.db,
                                                fqcn.as_ref(),
                                            )
                                            .map(|tps| {
                                                tps.iter()
                                                    .map(|tp| {
                                                        mir_types::Name::from(tp.name.as_ref())
                                                    })
                                                    .collect()
                                            })
                                            .unwrap_or_default();
                                        // Resolve the property's declared type against the
                                        // receiver's own concrete type args (e.g. `Box<int>`
                                        // binds `T -> int`) before deciding whether to skip:
                                        // a write through a receiver whose template args are
                                        // statically known should still be checked, not
                                        // unconditionally waved through just because the
                                        // docblock type mentions a template name.
                                        let class_tps = crate::db::class_template_params(
                                            self.db,
                                            fqcn.as_ref(),
                                        )
                                        .map(|tps| tps.to_vec())
                                        .unwrap_or_default();
                                        // `$this` leaves its class's templates open, so their defaults don't apply.
                                        let this_receiver = type_params.is_empty()
                                            && matches!(&pa.object.kind, ExprKind::Variable(v) if v.as_ref() == "this");
                                        let mut bindings = if this_receiver {
                                            FxHashMap::default()
                                        } else {
                                            crate::generic::build_class_bindings(
                                                &class_tps,
                                                type_params,
                                            )
                                        };
                                        let inherited_bindings =
                                            crate::db::inherited_template_bindings(
                                                self.db,
                                                fqcn.as_ref(),
                                                &bindings,
                                            );
                                        // Own-bindings-wins only when the
                                        // property is declared directly on
                                        // the receiver's own class
                                        // (`prop_owner`); otherwise the
                                        // ancestor that actually declares it
                                        // wins — same collision guard as the
                                        // read-side property access already
                                        // applies.
                                        if prop_owner.as_ref() == fqcn.as_ref() {
                                            for (k, v) in inherited_bindings {
                                                bindings.entry(k).or_insert(v);
                                            }
                                        } else {
                                            bindings.extend(inherited_bindings);
                                        }
                                        let resolved_prop_ty = if bindings.is_empty() {
                                            prop_ty.clone()
                                        } else {
                                            prop_ty.substitute_templates(&bindings)
                                        };
                                        // Skip the check if the resolved prop_ty or ty still
                                        // references any unresolvable template param
                                        // (class-level or method-level). Inside a generic
                                        // class, $this carries no concrete type args, so class
                                        // templates in prop_ty can't be resolved there, and
                                        // method templates in ty are likewise unknown.
                                        let skip =
                                            type_refs_any_template(
                                                &resolved_prop_ty,
                                                &class_tp_names,
                                            ) || type_refs_any_template(&ty, &class_tp_names)
                                                || type_refs_any_template(
                                                    &ty,
                                                    &ctx.template_param_names,
                                                );
                                        // A docblock-only (`@var`) property
                                        // accepts null (implicit null default);
                                        // widen for the compatibility decision
                                        // only, keeping the declared type in the
                                        // emitted message.
                                        let compat_ty = if prop_has_native_type {
                                            resolved_prop_ty.clone()
                                        } else {
                                            let mut t = resolved_prop_ty.clone();
                                            t.add_type(Atomic::TNull);
                                            t
                                        };
                                        if !skip
                                            && !property_assign_compatible(&ty, &compat_ty, self.db)
                                            && !crate::call::stringable_coercion_ok(
                                                &ty,
                                                &resolved_prop_ty,
                                                self,
                                            )
                                        {
                                            if is_property_type_coercion(
                                                &ty,
                                                &resolved_prop_ty,
                                                self.db,
                                            ) {
                                                self.emit(
                                                    IssueKind::PropertyTypeCoercion {
                                                        property: prop_name.clone(),
                                                        expected: format!("{resolved_prop_ty}"),
                                                        actual: format!("{ty}"),
                                                    },
                                                    Severity::Info,
                                                    span,
                                                );
                                            } else if let Some(kind) = partial_property_assignment(
                                                &ty,
                                                &compat_ty,
                                                &prop_name,
                                                &resolved_prop_ty,
                                                self.db,
                                            ) {
                                                let severity = kind.default_severity();
                                                self.emit(kind, severity, span);
                                            } else {
                                                self.emit(
                                                    IssueKind::InvalidPropertyAssignment {
                                                        property: prop_name.clone(),
                                                        expected: format!("{resolved_prop_ty}"),
                                                        actual: format!("{ty}"),
                                                    },
                                                    Severity::Warning,
                                                    span,
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                // Narrow the property type in prop_refined when the assignment is
                // compatible with the declared type (so the refined type is a valid
                // sub-type, e.g. assigning non-null to a nullable property).
                // Skip refinement on invalid assignments to avoid masking later errors.
                if let Some(obj_key) = crate::narrowing::chained_prop_receiver_key(&pa.object)
                    .filter(|k| crate::narrowing::receiver_key_is_stable(ctx, k, self.db))
                {
                    if let Some(prop_name) = extract_string_from_expr(&pa.property) {
                        // Constructor definite-assignment tracking: a plain
                        // `$this->prop = value` counts as initializing the
                        // property regardless of whether the assigned type is
                        // itself valid (an incompatible assignment is already
                        // flagged separately above; it still runs at runtime).
                        if ctx.inside_constructor && obj_key == "this" {
                            ctx.mark_this_prop_assigned(&prop_name);
                        }
                        let declared_opt: Option<std::sync::Arc<mir_types::Type>> =
                            obj_ty.types.iter().find_map(|a| {
                                if let Atomic::TNamedObject { fqcn, .. } = a {
                                    let here = crate::db::Fqcn::from_str(self.db, fqcn.as_ref());
                                    crate::db::find_property_in_chain(self.db, here, &prop_name)
                                        .and_then(|(_, p)| p.ty.clone())
                                } else {
                                    None
                                }
                            });
                        // Compare the non-null part of the assigned type: a
                        // nullable RHS (e.g. a stub method typed `T|null`) is
                        // still refinement-worthy when T itself narrows the
                        // declared type — the null part is preserved in the
                        // stored refinement, not discarded, so a later read
                        // correctly surfaces a possibly-null diagnostic
                        // instead of losing the narrowing entirely.
                        ctx.clear_prop_refined_chain(&obj_key, &prop_name);
                        if let Some(refined) =
                            property_refinement(self.db, &ty, declared_opt.as_deref())
                        {
                            ctx.set_prop_refined(&obj_key, &prop_name, refined);
                        } else {
                            // Assignment with incompatible or unknown (mixed) type: discard
                            // any stale guard-based narrowing so reads fall back to declared.
                            ctx.clear_prop_refined(&obj_key, &prop_name);
                        }
                    }
                }
            }
            ExprKind::StaticPropertyAccess(spa) => {
                if let Some((fqcn, prop_name)) =
                    resolve_static_prop_target(spa, ctx, self.db, &self.file)
                {
                    self.record_class_ref(&fqcn, spa.class.span);
                    self.record_symbol(
                        spa.class.span,
                        crate::symbol::ReferenceKind::ClassReference(fqcn.clone()),
                        crate::symbol::class_token_type(&fqcn),
                    );
                    self.record_receiver_type(
                        spa.class.span,
                        spa.member.span,
                        Type::single(Atomic::TClassString(Some(mir_types::Name::from(
                            fqcn.as_ref(),
                        )))),
                    );
                    let prop_name_opt = Some(prop_name);
                    if let Some(prop_name) = &prop_name_opt {
                        // Purity check: assigning to a static property in a @pure
                        // function. Unlike an instance property assignment (only
                        // impure through a parameter/captured receiver), a static
                        // property IS the shared external state — same as a
                        // global variable — so every write is impure, not just
                        // ones through a specific receiver. @mutation-free
                        // forbids it too, same as @pure.
                        if ctx.is_in_pure_fn || ctx.is_in_immutable_method {
                            self.emit(
                                IssueKind::ImpureStaticPropertyAssignment {
                                    class: fqcn.to_string(),
                                    property: prop_name.clone(),
                                },
                                Severity::Warning,
                                span,
                            );
                        }
                        // Without this, a static property write (Foo::$prop = ...,
                        // self::$prop = ..., static::$prop = ...) got no hover,
                        // go-to-definition, or find-all-references at all — unlike
                        // the read path (analyze_static_property_access), which
                        // records both. Key by the declaring owner, not the
                        // accessed-through class, matching the read path.
                        let here = crate::db::Fqcn::from_str(self.db, fqcn.as_ref());
                        let found = crate::db::find_property_in_chain(self.db, here, prop_name);
                        let late_bound = matches!(&spa.class.kind, ExprKind::Name(n)
                            if n.as_str().eq_ignore_ascii_case("static"));
                        if found.is_none() && !late_bound {
                            self.report_undefined_static_property(
                                &fqcn,
                                prop_name,
                                spa.member.span,
                            );
                        }
                        let prop_owner = found.map(|(cls, _)| cls).unwrap_or_else(|| fqcn.clone());
                        self.record_ref(
                            std::sync::Arc::from(format!("prop:{}::{}", prop_owner, prop_name)),
                            spa.member.span,
                        );
                        if self.pure_write_target {
                            self.record_ref(
                                std::sync::Arc::from(format!(
                                    "propw:{}::{}",
                                    prop_owner, prop_name
                                )),
                                spa.member.span,
                            );
                        }
                        self.record_symbol(
                            spa.member.span,
                            crate::symbol::ReferenceKind::PropertyAccess {
                                class: prop_owner,
                                property: std::sync::Arc::from(prop_name.as_str()),
                            },
                            ty.clone(),
                        );
                    }
                    if let Some(prop_name) = prop_name_opt.clone() {
                        let here = crate::db::Fqcn::from_str(self.db, fqcn.as_ref());
                        if let Some((owner_cls, prop_def)) =
                            crate::db::find_property_in_chain(self.db, here, &prop_name)
                        {
                            // A `@readonly`-tagged static property has no constructor-
                            // scoped "first write" the way an instance property does —
                            // PHP itself doesn't allow a native `readonly` keyword on a
                            // static property at all, so the docblock-only annotation's
                            // only sensible semantics is "never legal to write from
                            // outside its own declaration", unconditionally.
                            if prop_def.is_readonly {
                                self.emit(
                                    IssueKind::ReadonlyPropertyAssignment {
                                        class: owner_cls.to_string(),
                                        property: prop_name.clone(),
                                        unset: false,
                                    },
                                    Severity::Error,
                                    span,
                                );
                            }
                            if self.set_visibility_violated(&prop_def, &owner_cls, &prop_name, ctx)
                            {
                                self.emit(
                                    IssueKind::InaccessibleProperty {
                                        class: owner_cls.to_string(),
                                        property: prop_name.clone(),
                                    },
                                    Severity::Error,
                                    span,
                                );
                            }
                            let prop_has_native_type = prop_def.has_native_type;
                            if let Some(prop_ty) = prop_def.ty.as_deref() {
                                if !prop_ty.is_mixed_not_template() && !ty.is_mixed_not_template() {
                                    let class_tp_names: FxHashSet<mir_types::Name> =
                                        crate::db::class_template_params(self.db, fqcn.as_ref())
                                            .map(|tps| {
                                                tps.iter()
                                                    .map(|tp| {
                                                        mir_types::Name::from(tp.name.as_ref())
                                                    })
                                                    .collect()
                                            })
                                            .unwrap_or_default();
                                    // A static access has no receiver instance to carry
                                    // type args, but an `@extends Box<int>` clause on the
                                    // accessed class itself still statically binds the
                                    // declaring class's template param — resolve that
                                    // before deciding whether to skip.
                                    let bindings = crate::db::inherited_template_bindings(
                                        self.db,
                                        fqcn.as_ref(),
                                        &FxHashMap::default(),
                                    );
                                    let resolved_prop_ty = if bindings.is_empty() {
                                        prop_ty.clone()
                                    } else {
                                        prop_ty.substitute_templates(&bindings)
                                    };
                                    let skip =
                                        type_refs_any_template(&resolved_prop_ty, &class_tp_names)
                                            || type_refs_any_template(&ty, &class_tp_names)
                                            || type_refs_any_template(
                                                &ty,
                                                &ctx.template_param_names,
                                            );
                                    // A docblock-only (`@var`) property
                                    // accepts null (implicit null default);
                                    // widen for the compatibility decision
                                    // only, keeping the declared type in the
                                    // emitted message.
                                    let compat_ty = if prop_has_native_type {
                                        resolved_prop_ty.clone()
                                    } else {
                                        let mut t = resolved_prop_ty.clone();
                                        t.add_type(Atomic::TNull);
                                        t
                                    };
                                    if !skip
                                        && !property_assign_compatible(&ty, &compat_ty, self.db)
                                    {
                                        if is_property_type_coercion(
                                            &ty,
                                            &resolved_prop_ty,
                                            self.db,
                                        ) {
                                            self.emit(
                                                IssueKind::PropertyTypeCoercion {
                                                    property: prop_name.clone(),
                                                    expected: format!("{resolved_prop_ty}"),
                                                    actual: format!("{ty}"),
                                                },
                                                Severity::Info,
                                                span,
                                            );
                                        } else if let Some(kind) = partial_property_assignment(
                                            &ty,
                                            &compat_ty,
                                            &prop_name,
                                            &resolved_prop_ty,
                                            self.db,
                                        ) {
                                            let severity = kind.default_severity();
                                            self.emit(kind, severity, span);
                                        } else {
                                            self.emit(
                                                IssueKind::InvalidPropertyAssignment {
                                                    property: prop_name.clone(),
                                                    expected: format!("{resolved_prop_ty}"),
                                                    actual: format!("{ty}"),
                                                },
                                                Severity::Warning,
                                                span,
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                    // Narrow the static property type the same way an instance
                    // property is narrowed on assignment (reusing prop_refined,
                    // keyed by the FQCN instead of a receiver variable name — a
                    // FQCN can never collide with a real PHP variable name).
                    if let Some(prop_name) = prop_name_opt {
                        let here = crate::db::Fqcn::from_str(self.db, fqcn.as_ref());
                        let declared_opt =
                            crate::db::find_property_in_chain(self.db, here, &prop_name)
                                .and_then(|(_, p)| p.ty.clone());
                        // Same non-null comparison as the instance-property
                        // path above — see the comment there.
                        if let Some(refined) =
                            property_refinement(self.db, &ty, declared_opt.as_deref())
                        {
                            ctx.set_prop_refined(fqcn.as_ref(), &prop_name, refined);
                        } else {
                            ctx.clear_prop_refined(fqcn.as_ref(), &prop_name);
                        }
                    }
                }
            }
            ExprKind::ArrayAccess(aa) => {
                // Collect the full index chain from outermost to innermost.

                // For `$arr[$a][$b] = $val`, this gives [type($b), type($a)].
                // None means push notation (`[]`), which produces TList rather than TArray.
                // The base variable's key is the innermost (last in vec), and
                // intermediate indices are used to wrap the value type.
                let outer_key: Option<Type> = aa
                    .index
                    .as_ref()
                    .map(|idx| super::helpers::coerce_array_key_type(&self.analyze(idx, ctx)));
                // Parallel chain of literal array keys (same order as key_chain),
                // used to route a fully-literal nested write (`$arr['a']['b'] = $v`)
                // through a precise per-property update instead of widening the
                // whole outer shape.
                let mut literal_key_chain: Vec<Option<mir_types::ArrayKey>> =
                    vec![aa.index.as_ref().and_then(|idx| {
                        super::helpers::literal_array_key_of_index(&idx.kind, outer_key.as_ref())
                    })];
                let mut key_chain: Vec<Option<Type>> = vec![outer_key];
                let mut base: &Expr = &aa.array;
                loop {
                    match &base.kind {
                        ExprKind::Variable(name) => {
                            let name_str = name.trim_start_matches('$');
                            // Purity check: `$GLOBALS['x'] = …` / `$_SESSION['x']
                            // = …` reach the same external mutable state as
                            // `global $x;` — mirrors the read-side check in
                            // expr/arrays.rs::analyze_array_access, which this
                            // write path had no equivalent of at all.
                            if (ctx.is_in_pure_fn || ctx.is_in_immutable_method)
                                && crate::util::is_superglobal_name(name_str)
                            {
                                self.emit(
                                    IssueKind::ImpureGlobalVariable {
                                        variable: literal_key_chain
                                            .last()
                                            .and_then(|k| k.as_ref())
                                            .map(|k| match k {
                                                mir_types::atomic::ArrayKey::String(s) => {
                                                    s.to_string()
                                                }
                                                mir_types::atomic::ArrayKey::Int(i) => {
                                                    i.to_string()
                                                }
                                            })
                                            .unwrap_or_else(|| name_str.to_string()),
                                    },
                                    Severity::Warning,
                                    span,
                                );
                            }
                            // `$items['k'] = …` on a by-ref PARAMETER mutates
                            // caller-visible state through the reference,
                            // same as a plain `$items = …` overwrite (which
                            // `assign_to_target`'s own `Variable` arm already
                            // catches) — this array-index-write arm had no
                            // counterpart at all.
                            if (ctx.is_in_pure_fn || ctx.is_in_immutable_method)
                                && ctx
                                    .byref_param_names
                                    .contains(&mir_types::Name::from(name_str))
                                && ctx.param_names.contains(&mir_types::Name::from(name_str))
                            {
                                self.emit(
                                    IssueKind::ImpureByRefAssignment {
                                        variable: name_str.to_string(),
                                    },
                                    Severity::Warning,
                                    span,
                                );
                            }
                            // `$arr['k'] = v` through a by-ref base is a write
                            // observable by the caller through the reference —
                            // mark the base as read/consumed, same as the
                            // plain-`Variable`-target arm's equivalent
                            // treatment of a whole-value overwrite
                            // (`$x = v;` on a by-ref param). Without this, a
                            // by-ref out-param only ever written via nested
                            // offset assignment (a very common PHP shape,
                            // `function f(array &$out) { $out['k'] = v; }`)
                            // was flagged UnusedParam. Gated on byref_param_names
                            // (not unconditional): a plain local array's
                            // offset-write must NOT count as a read, or
                            // `$a = []; $a[0] = 1;` with $a never read
                            // afterwards would stop being flagged.
                            if ctx
                                .byref_param_names
                                .contains(&mir_types::Name::from(name_str))
                            {
                                ctx.mark_read(mir_types::Name::from(name_str));
                                ctx.mark_consumed(name_str);
                            }
                            // Base key: innermost index in the chain (closest to $arr).
                            let base_key_opt = key_chain.last().unwrap().clone();
                            let base_key = base_key_opt.unwrap_or_else(Type::mixed);
                            // Only a single-level write ($arr[<key>] = $val, no
                            // nested chain) has a directly-known literal key —
                            // used to update just that one shape property
                            // in place instead of widening the whole shape.
                            // Reuses the `literal_array_key_of_kind` resolution
                            // already computed for `literal_key_chain` above.
                            let literal_key: Option<mir_types::ArrayKey> = if key_chain.len() == 1 {
                                literal_key_chain.last().cloned().flatten()
                            } else {
                                None
                            };
                            // Wrap the assigned value with intermediate keys, innermost
                            // (closest to the value) first. `key_chain` is populated
                            // outermost-AST-node-first, i.e. index 0 is the innermost path
                            // segment (`$a['x']['y']['z'] = 1` pushes 'z' before 'y' before
                            // 'x'), so iterating it in its natural order already applies
                            // keys innermost-to-outermost — do NOT reverse it, or a 3+-level
                            // chain wraps its middle keys in the wrong order.
                            // None entries ([] push) produce TList instead of TArray.
                            let mut wrapped_value = ty.clone();
                            for k_opt in key_chain[..key_chain.len() - 1].iter() {
                                wrapped_value = match k_opt {
                                    None => Type::single(Atomic::TNonEmptyList {
                                        value: Box::new(wrapped_value),
                                    }),
                                    Some(k) => Type::single(Atomic::TArray {
                                        key: Box::new(k.clone()),
                                        value: Box::new(wrapped_value),
                                    }),
                                };
                            }
                            if !ctx.var_is_defined(name_str) {
                                let name_sym = mir_types::Name::from(name_str);
                                let init_ty = match &key_chain.last().unwrap() {
                                    None => Type::single(Atomic::TList {
                                        value: Box::new(wrapped_value),
                                    }),
                                    Some(_) => Type::single(Atomic::TArray {
                                        key: Box::new(base_key),
                                        value: Box::new(wrapped_value),
                                    }),
                                };
                                std::sync::Arc::make_mut(&mut ctx.vars).insert(
                                    name_sym,
                                    mir_codebase::definitions::wrap_var_type(init_ty),
                                );
                                std::sync::Arc::make_mut(&mut ctx.assigned_vars).insert(name_sym);
                                let (line, col_start) = self.offset_to_line_col(base.span.start);
                                let (line_end, col_end) = self.offset_to_line_col(base.span.end);
                                ctx.record_var_location(
                                    name_str, line, col_start, line_end, col_end,
                                );
                            } else {
                                let current = ctx.get_var(name_str);
                                // An offset write on an object goes through its handle
                                // (`offsetSet`), so it uses the variable like `$obj->p = v`.
                                if current.types.iter().any(Atomic::is_object) {
                                    ctx.mark_read(mir_types::Name::from(name_str));
                                    ctx.mark_consumed(name_str);
                                }
                                // `$obj[$k] = $v` on an ArrayAccess-implementing receiver
                                // calls offsetSet($k, $v) — the object's own tracked type
                                // doesn't change (unlike a plain array widening), and the
                                // assigned value must satisfy offsetSet's own declared
                                // parameter type instead of falling into the plain-PHP-
                                // array shape-widening logic below, which doesn't apply
                                // to it at all.
                                let array_access_only = !current.is_mixed()
                                    && !current.types.is_empty()
                                    && current.types.iter().all(|a| {
                                        matches!(a, Atomic::TNamedObject { fqcn, .. }
                                            if crate::expr::arrays::implements_array_access(self.db, fqcn))
                                    });
                                if array_access_only && key_chain.len() == 1 {
                                    for atomic in &current.types {
                                        if let Atomic::TNamedObject { fqcn, type_params } = atomic {
                                            if let Some(expected) =
                                                crate::expr::arrays::resolve_array_access_offset_set_value_type(
                                                    self.db, fqcn, type_params,
                                                )
                                            {
                                                // An unparameterized receiver leaves its templates unbound.
                                                let unbound = expected.contains(|a| {
                                                    matches!(a, Atomic::TTemplateParam { .. })
                                                });
                                                if !expected.is_mixed()
                                                    && !unbound
                                                    && !property_assign_compatible(
                                                        &ty, &expected, self.db,
                                                    )
                                                {
                                                    self.emit(
                                                        IssueKind::InvalidArgument {
                                                            param: "value".to_string(),
                                                            fn_name: "offsetSet".to_string(),
                                                            expected: expected.to_string(),
                                                            actual: ty.to_string(),
                                                        },
                                                        Severity::Error,
                                                        span,
                                                    );
                                                }
                                            }
                                        }
                                    }
                                    break;
                                }
                                // Check if assigning to array offset of a non-array scalar
                                if !current.is_mixed()
                                    && !current.types.is_empty()
                                    && current.types.iter().all(|a| {
                                        matches!(
                                            a,
                                            Atomic::TInt
                                                | Atomic::TLiteralInt(_)
                                                | Atomic::TIntRange { .. }
                                                | Atomic::TPositiveInt
                                                | Atomic::TFloat
                                                | Atomic::TIntegralFloat
                                                | Atomic::TLiteralFloat(_, _)
                                                | Atomic::TBool
                                                | Atomic::TTrue
                                                | Atomic::TFalse
                                        )
                                    })
                                {
                                    self.emit(
                                        IssueKind::InvalidArrayAssignment {
                                            ty: current.to_string(),
                                        },
                                        Severity::Error,
                                        span,
                                    );
                                }
                                // A fully-literal nested write (`$arr['a']['b'] = $v`)
                                // can be routed through a precise per-property update
                                // at every level instead of widening the whole outer
                                // shape — try that first (innermost key first, i.e.
                                // the reverse of the outermost-first chain), falling
                                // back to the existing generic accumulator when the
                                // path isn't fully literal or doesn't cleanly resolve.
                                let nested_path: Option<Vec<mir_types::ArrayKey>> =
                                    if key_chain.len() > 1 {
                                        literal_key_chain
                                            .iter()
                                            .rev()
                                            .cloned()
                                            .collect::<Option<Vec<_>>>()
                                    } else {
                                        None
                                    };
                                let nested_update = nested_path.and_then(|path| {
                                    super::helpers::set_nested_keyed_value(&current, &path, &ty)
                                });
                                // A dynamic outer key does not make every deeper key
                                // unknowable. For `$rows[$id]['tags'][] = $tag`, preserve
                                // the shape of each existing row and update its literal
                                // `tags` path, rather than replacing the row with a partial
                                // synthetic wrapper. Pushes are represented in the leaf as a
                                // list update; literal keys form the path from the outer value
                                // inward.
                                let dynamic_outer_nested_update = if nested_update.is_none()
                                    && key_chain.len() > 1
                                    && literal_key_chain.last().is_some_and(Option::is_none)
                                    && key_chain[..key_chain.len() - 1]
                                        .iter()
                                        .zip(&literal_key_chain)
                                        .all(|(key, literal)| key.is_none() || literal.is_some())
                                {
                                    let mut leaf = ty.clone();
                                    for key in key_chain[..key_chain.len() - 1].iter() {
                                        if key.is_none() {
                                            leaf = Type::single(Atomic::TList {
                                                value: Box::new(leaf),
                                            });
                                        }
                                    }
                                    let path: Vec<_> = literal_key_chain
                                        [..literal_key_chain.len() - 1]
                                        .iter()
                                        .rev()
                                        .filter_map(Clone::clone)
                                        .collect();
                                    super::helpers::set_nested_value_through_generic_array_key(
                                        &current, &path, &leaf,
                                    )
                                } else {
                                    None
                                };
                                let nested_write_path = if nested_update.is_none()
                                    && dynamic_outer_nested_update.is_none()
                                    && key_chain.len() > 1
                                {
                                    let steps: Vec<_> = key_chain
                                        .iter()
                                        .zip(&literal_key_chain)
                                        .rev()
                                        .map(|(key, literal)| match (key, literal) {
                                            (None, _) => super::helpers::WriteStep::Push,
                                            (Some(_), Some(k)) => {
                                                super::helpers::WriteStep::Literal(k.clone())
                                            }
                                            (Some(k), None) => {
                                                super::helpers::WriteStep::Dynamic(k.clone())
                                            }
                                        })
                                        .collect();
                                    super::helpers::set_nested_write_path(&current, &steps, &ty)
                                } else {
                                    None
                                };
                                let declared_ceiling =
                                    ctx.declared_var_types.get(&mir_types::Name::from(name_str));
                                let updated = match nested_update
                                    .or(dynamic_outer_nested_update)
                                    .or(nested_write_path)
                                {
                                    Some(updated) => updated,
                                    None => match &key_chain.last().unwrap() {
                                        None => widen_array_as_list(
                                            &current,
                                            &wrapped_value,
                                            ctx.inside_loop,
                                            declared_ceiling,
                                        ),
                                        Some(_) => widen_array_with_value_and_key(
                                            &current,
                                            &wrapped_value,
                                            &base_key,
                                            literal_key.as_ref(),
                                            ctx.inside_loop,
                                            declared_ceiling,
                                        ),
                                    },
                                };
                                ctx.set_var(name_str, updated);
                            }
                            break;
                        }
                        ExprKind::ArrayAccess(inner) => {
                            // Coerce to PHP's canonical array-key form (bool ->
                            // 0/1, float truncates, null -> ""), same as
                            // `outer_key` above — otherwise a nested write whose
                            // OUTER index is dynamic falls through to this raw,
                            // uncoerced type for every key but the innermost.
                            let inner_key: Option<Type> = inner.index.as_ref().map(|idx| {
                                super::helpers::coerce_array_key_type(&self.analyze(idx, ctx))
                            });
                            literal_key_chain.push(inner.index.as_ref().and_then(|idx| {
                                super::helpers::literal_array_key_of_index(
                                    &idx.kind,
                                    inner_key.as_ref(),
                                )
                            }));
                            key_chain.push(inner_key);
                            base = &inner.array;
                        }
                        ExprKind::PropertyAccess(pa) => {
                            // `$this->items[$k] = …` / `$param->items[] = …`:
                            // an array-index write through a property base is
                            // still a mutation of that property (it changes
                            // the array's contents in place), so it must go
                            // through the same purity/immutability checks as
                            // a plain `$obj->items = …` assignment.
                            self.check_property_write_purity(pa, ctx, span);
                            self.check_property_readonly_write(pa, ctx, span, true, false);
                            self.check_dynamic_property_write_base(pa, ctx, span);
                            let prop_ty = self.analyze(base, ctx);
                            if let (1, Some(Some(key))) =
                                (key_chain.len(), literal_key_chain.first())
                            {
                                self.refine_property_shape_write(pa, &prop_ty, key, &ty, ctx);
                            }
                            self.refine_property_vivified(pa, ctx);
                            break;
                        }
                        ExprKind::StaticPropertyAccess(spa) => {
                            // `self::$items[$k] = …` / `Foo::$items[] = …`:
                            // same mutation-through-index-write reasoning as
                            // the instance-property arm above, mirroring the
                            // plain `self::$items = …` static-write check
                            // (there's no immutable-context mirror for
                            // statics — see the plain write arm's own comment).
                            if let Some((fqcn, prop_name)) =
                                resolve_static_prop_target(spa, ctx, self.db, &self.file)
                            {
                                if ctx.is_in_pure_fn || ctx.is_in_immutable_method {
                                    self.emit(
                                        IssueKind::ImpureStaticPropertyAssignment {
                                            class: fqcn.to_string(),
                                            property: prop_name.clone(),
                                        },
                                        Severity::Warning,
                                        span,
                                    );
                                }
                                // `self::$store['k'] = …` mutates the array
                                // the same way a plain `self::$store = …`
                                // write would — reuse the same is_readonly
                                // lookup the plain static-write arm above
                                // already does, unconditionally (readonly
                                // is a class contract, not scoped to
                                // @pure-annotated functions).
                                self.check_static_prop_offset_write_visibility(
                                    &fqcn, &prop_name, ctx, span,
                                );
                                if let Some((owner_cls, prop_def)) =
                                    crate::db::find_property_in_chain(
                                        self.db,
                                        crate::db::Fqcn::from_str(self.db, fqcn.as_ref()),
                                        &prop_name,
                                    )
                                {
                                    if prop_def.is_readonly {
                                        self.emit(
                                            IssueKind::ReadonlyPropertyAssignment {
                                                class: owner_cls.to_string(),
                                                property: prop_name,
                                                unset: false,
                                            },
                                            Severity::Error,
                                            span,
                                        );
                                    }
                                }
                            }
                            let _ = self.analyze(base, ctx);
                            break;
                        }
                        _ => {
                            // Non-variable base: analyze it as a read so any
                            // nested property access records its reference.
                            let _ = self.analyze(base, ctx);
                            break;
                        }
                    }
                }
            }
            ExprKind::VariableVariable(inner) => {
                // A variable-variable assignment may define arbitrarily-named
                // variables (e.g. `${$key} = …` or `${"$key"} = …`). Once seen,
                // later reads of otherwise-unknown variables must not be reported
                // as undefined — we cannot prove they were not defined here.
                ctx.has_dynamic_var_def = true;
                // Unless the target name is a single known literal, the defined
                // variables may be consumed by name elsewhere.
                let mut names_known = false;
                if let Some(var_name) = extract_simple_var(inner) {
                    ctx.mark_read(mir_types::Name::from(var_name));
                    ctx.mark_consumed(var_name);
                    let var_ty = ctx.get_var(var_name);
                    names_known = matches!(var_ty.types.as_slice(), [Atomic::TLiteralString(_)]);
                    for atomic in &var_ty.types {
                        if let Atomic::TLiteralString(accessed_var_name) = atomic {
                            ctx.set_var(accessed_var_name.as_ref(), ty.clone());
                            let (line, col_start) = self.offset_to_line_col(target.span.start);
                            let (line_end, col_end) = self.offset_to_line_col(target.span.end);
                            ctx.record_var_location(
                                accessed_var_name,
                                line,
                                col_start,
                                line_end,
                                col_end,
                            );
                        }
                    }
                }
                if !names_known {
                    ctx.has_dynamic_var_read = true;
                }
            }
            _ => {}
        }
    }
}

/// The type a property holds after assigning `assigned`; `None` when the
/// assignment leaves no usable refinement.
fn property_refinement(
    db: &dyn MirDatabase,
    assigned: &Type,
    declared: Option<&Type>,
) -> Option<Type> {
    if assigned.is_mixed() {
        // Unknown value: keep it `mixed` rather than flag the declared `T|null` either way.
        return declared
            .filter(|d| !d.is_mixed() && d.is_nullable())
            .map(|_| assigned.clone());
    }
    let Some(declared) = declared else {
        return Some(assigned.clone());
    };
    if crate::subtype::is_subtype(db, &assigned.remove_null(), declared) {
        return Some(assigned.clone());
    }
    // A coercion that doesn't throw leaves a value of the declared type.
    (!assigned.is_nullable() && is_property_type_coercion(assigned, declared, db))
        .then(|| declared.remove_null())
}

/// Built-in classes PHP declares `@strict-properties` (`ZEND_ACC_NO_DYNAMIC_PROPERTIES`):
/// creating a property on one throws. `Directory` joins them only in 8.5.
const NO_DYNAMIC_PROPERTIES: &[&str] = &[
    "AddressInfo",
    "BcMath\\Number",
    "Closure",
    "CurlHandle",
    "CurlMultiHandle",
    "CurlShareHandle",
    "CurlSharePersistentHandle",
    "DateError",
    "DateException",
    "DateInvalidOperationException",
    "DateInvalidTimeZoneException",
    "DateMalformedIntervalStringException",
    "DateMalformedPeriodStringException",
    "DateMalformedStringException",
    "DateObjectError",
    "DateRangeError",
    "Dba\\Connection",
    "DeflateContext",
    "DelayedTargetValidation",
    "Deprecated",
    "Dom\\Implementation",
    "Dom\\NamespaceInfo",
    "Dom\\Node",
    "Dom\\TokenList",
    "EnchantBroker",
    "EnchantDictionary",
    "Fiber",
    "FTP\\Connection",
    "GdFont",
    "GdImage",
    "Generator",
    "InflateContext",
    "IntlListFormatter",
    "IntlNumberFormatter",
    "IntlNumberRangeFormatter",
    "IntlRelativeDateTimeFormatter",
    "Io\\Poll\\Context",
    "Io\\Poll\\StreamPollHandle",
    "Io\\Poll\\Watcher",
    "LDAP\\Connection",
    "LDAP\\Result",
    "LDAP\\ResultEntry",
    "NoDiscard",
    "Odbc\\Connection",
    "Odbc\\Result",
    "Openssl\\OpenSSLAsymmetricKey",
    "Openssl\\OpenSSLCertificate",
    "Openssl\\OpenSSLCertificateSigningRequest",
    "Openssl\\Psk",
    "Openssl\\Session",
    "Override",
    "Pdo\\Dblib",
    "Pdo\\Firebird",
    "Pdo\\Mysql",
    "Pdo\\Odbc",
    "Pdo\\Pgsql",
    "Pdo\\Sqlite",
    "PgSql\\Connection",
    "PgSql\\Lob",
    "PgSql\\Result",
    "Random\\BrokenRandomEngineError",
    "Random\\Engine\\Mt19937",
    "Random\\Engine\\PcgOneseq128XslRr64",
    "Random\\Engine\\Secure",
    "Random\\Engine\\Xoshiro256StarStar",
    "Random\\RandomError",
    "Random\\RandomException",
    "Random\\Randomizer",
    "ReflectionConstant",
    "SensitiveParameter",
    "SensitiveParameterValue",
    "Shmop",
    "Soap\\Sdl",
    "Soap\\Url",
    "Socket",
    "SodiumCryptoXofShake128State",
    "SodiumCryptoXofShake256State",
    "SodiumCryptoXofTurboshake128State",
    "SodiumCryptoXofTurboshake256State",
    "SQLite3Exception",
    "SysvMessageQueue",
    "SysvSemaphore",
    "SysvSharedMemory",
    "Time\\Duration",
    "Time\\TimeException",
    "Uri\\InvalidUriException",
    "Uri\\Rfc3986\\Uri",
    "Uri\\Rfc3986\\UriBuilder",
    "Uri\\UriError",
    "Uri\\UriException",
    "Uri\\WhatWg\\InvalidUrlException",
    "Uri\\WhatWg\\Url",
    "Uri\\WhatWg\\UrlValidationError",
    "WeakMap",
    "WeakReference",
    "XMLParser",
];

/// The declaring class PHP names, except that an enum's `name` / `value` (declared on the
/// stub interfaces) belong to the enum itself.
fn readonly_error_class(db: &dyn MirDatabase, accessed: &str, owner: &str) -> String {
    if crate::db::class_kind(db, owner).is_some_and(|k| k.is_interface) {
        accessed.to_string()
    } else {
        owner.to_string()
    }
}
