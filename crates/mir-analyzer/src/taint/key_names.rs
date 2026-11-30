use super::*;
use crate::ast_ext::ArgExt as _;
use crate::ast_ext::ByteStringExt as _;
use crate::ast_ext::FunctionRefExt as _;
use crate::ast_ext::NameResolveExt as _;

/// Taint of the key names of the array `expr` yields when iterated, given the `whole` taint of its
/// contents: arrays whose keys are tracked exactly don't pass their values' taint on to their keys.
pub fn iteration_key_taint(
    expr: &Expr,
    whole: Taint,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    let tracked_variable =
        matches!(&unwrap_parens(expr).kind, ExprKind::Variable(var) if ctx.has_exact_keys(var));
    let call = matches!(
        &unwrap_parens(expr).kind,
        ExprKind::FunctionCall(_)
            | ExprKind::MethodCall(_)
            | ExprKind::NullsafeMethodCall(_)
            | ExprKind::StaticMethodCall(_)
    );
    // A call's values can be clean while the keys it returns aren't.
    if whole.is_empty() && !tracked_variable && !call {
        return key_names_taint(expr, ctx);
    }
    exact_key_names(expr, ctx, db, file).unwrap_or_else(|| whole | key_names_taint(expr, ctx))
}

/// Taint of the key names of the array `expr` evaluates to, when it is known exactly.
pub fn exact_key_names(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<Taint> {
    let expr = unwrap_parens(expr);
    match &expr.kind {
        ExprKind::Variable(var) => ctx
            .has_exact_keys(var)
            .then(|| ctx.key_names_taint(var.trim_start_matches('$'))),
        ExprKind::ArrayAccess(aa) => exact_element_key_names(&aa.array, ctx, db, file),
        ExprKind::Array(elements) => {
            let mut keys = Taint::NONE;
            for element in elements {
                if element.is_spread() {
                    return None;
                }
                if let Some(key) = &element.key {
                    keys |= expr_taint(key, ctx, db, file);
                }
            }
            Some(keys)
        }
        // The result holds each operand's keys; `array_merge()` renumbers integer ones.
        ExprKind::Binary(op) if op.op == php_ast::ast::BinaryOp::Add => Some(
            exact_key_names(&op.left, ctx, db, file)? | exact_key_names(&op.right, ctx, db, file)?,
        ),
        ExprKind::FunctionCall(fc) => match keyed_builtin(fc, db, file) {
            None if let Some(operands) = crate::expr::assignment::merge_operands(fc, db, file) => {
                operands.into_iter().try_fold(Taint::NONE, |keys, operand| {
                    Some(keys | param_aware_key_names(operand, ctx, db, file)?)
                })
            }
            Some((keys, _)) => Some(value_taint(keys, ctx, db, file)),
            None if compact_key_taints(fc, ctx, db, file).is_some() => Some(Taint::NONE),
            None => match key_subset_of(fc, db, file) {
                Some(array) => {
                    let keys = iteration_key_taint(
                        array,
                        value_taint(array, ctx, db, file),
                        ctx,
                        db,
                        file,
                    );
                    Some(param_key_labels(array, keys, ctx))
                }
                None => call_keys_taint(expr, false, ctx, db, file),
            },
        },
        ExprKind::MethodCall(_)
        | ExprKind::NullsafeMethodCall(_)
        | ExprKind::StaticMethodCall(_) => call_keys_taint(expr, false, ctx, db, file),
        ExprKind::Ternary(t) => {
            let then_expr = t.then_expr.as_ref().unwrap_or(&t.condition);
            Some(
                exact_key_names(then_expr, ctx, db, file)?
                    | exact_key_names(&t.else_expr, ctx, db, file)?,
            )
        }
        ExprKind::Bool(_) | ExprKind::Null | ExprKind::Int(_) | ExprKind::Float(_) => {
            Some(Taint::NONE)
        }
        _ => None,
    }
}

/// [`exact_key_names`], where a parameter's own array gives its key label, which the call
/// resolves to the argument's key names.
pub fn param_aware_key_names(
    operand: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<Taint> {
    if let Some(keys) = exact_key_names(operand, ctx, db, file) {
        return Some(keys);
    }
    if !matches!(unwrap_parens(operand).kind, ExprKind::Variable(_)) {
        return None;
    }
    let whole = value_taint(operand, ctx, db, file);
    if !ctx.summarizing_taint || whole.is_empty() || !whole.concrete().is_empty() {
        return None;
    }
    let keys = param_key_labels(operand, whole, ctx);
    (keys != whole).then_some(keys)
}

/// The array whose keys a builtin's result keeps a subset of: `array_filter($a)`.
fn key_subset_of<'e>(
    fc: &'e php_ast::owned::FunctionCallExpr,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<&'e Expr> {
    let first = fc
        .args
        .first()
        .filter(|a| !a.unpack() && a.name.is_none())?;
    let function = fc.name.kind.function_ref(db, file)?;
    let name = crate::util::php_ident_lowercase(function.global_name(db, file)?);
    matches!(
        name.as_str(),
        "array_filter"
            | "array_unique"
            | "array_diff"
            | "array_diff_key"
            | "array_diff_assoc"
            | "array_intersect"
            | "array_intersect_key"
            | "array_intersect_assoc"
    )
    .then(|| first.value())
    .flatten()
}

/// What a builtin building an array from keys takes them from, and its values from:
/// `array_flip($a)` keys by `$a`'s values and holds `$a`'s keys.
enum KeyedValues<'e> {
    KeysOf(&'e Expr),
    Value(&'e Expr),
}

fn keyed_builtin<'e>(
    fc: &'e php_ast::owned::FunctionCallExpr,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<(&'e Expr, KeyedValues<'e>)> {
    if fc.args.iter().any(|a| a.unpack() || a.name.is_some()) {
        return None;
    }
    let function = fc.name.kind.function_ref(db, file)?;
    let name = function.global_name(db, file)?;
    let arg = |i: usize| fc.args.get(i).and_then(|a| a.value());
    match crate::util::php_ident_lowercase(name).as_str() {
        "array_flip" if fc.args.len() == 1 => Some((arg(0)?, KeyedValues::KeysOf(arg(0)?))),
        "array_fill_keys" | "array_combine" if fc.args.len() == 2 => {
            Some((arg(0)?, KeyedValues::Value(arg(1)?)))
        }
        _ => None,
    }
}

/// Values of the array a keyed builtin returns, apart from its key names.
pub fn keyed_builtin_value_taints(
    fc: &php_ast::owned::FunctionCallExpr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<crate::flow_state::KeyTaint> {
    let rest = match keyed_builtin(fc, db, file)?.1 {
        KeyedValues::KeysOf(array) => {
            let keys = iteration_key_taint(array, value_taint(array, ctx, db, file), ctx, db, file);
            param_key_labels(array, keys, ctx)
        }
        KeyedValues::Value(value) => value_taint(value, ctx, db, file),
    };
    Some(crate::flow_state::KeyTaint {
        rest,
        ..Default::default()
    })
}

/// Taint of the key names of the arrays held by the elements of the array `expr` evaluates to.
pub fn exact_element_key_names(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<Taint> {
    let expr = unwrap_parens(expr);
    match &expr.kind {
        ExprKind::Variable(var) => ctx
            .has_exact_keys(var)
            .then(|| ctx.element_key_names_taint(var)),
        ExprKind::Array(elements) => {
            let mut keys = Taint::NONE;
            for element in elements {
                if element.is_spread() {
                    return None;
                }
                let value = element.value();
                keys |= exact_key_names(value, ctx, db, file)
                    .unwrap_or_else(|| expr_taint(value, ctx, db, file));
            }
            Some(keys)
        }
        ExprKind::FunctionCall(_)
        | ExprKind::MethodCall(_)
        | ExprKind::NullsafeMethodCall(_)
        | ExprKind::StaticMethodCall(_) => call_keys_taint(expr, true, ctx, db, file),
        _ => None,
    }
}

/// What a call's summary says about the array it returns.
#[derive(Clone, Copy)]
enum ReturnedPart {
    Keys,
    ElementKeys,
    Elements,
}

/// Key names the array a call to user code returns carries, or with `elements` the key names
/// of the arrays its elements hold, from the callee's summary.
fn call_keys_taint(
    call: &Expr,
    elements: bool,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<Taint> {
    let part = if elements {
        ReturnedPart::ElementKeys
    } else {
        ReturnedPart::Keys
    };
    call_returned_part(call, part, ctx, db, file).map(|keys| keys.rest)
}

/// Taint of each element of the array a call to user code returns, from the callee's summary.
pub fn call_return_elements(
    call: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<crate::flow_state::KeyTaint> {
    let elements = call_returned_part(call, ReturnedPart::Elements, ctx, db, file)?;
    // Elements keep what the whole result rules out; their own element label slots stay.
    let whole = expr_taint(call, ctx, db, file);
    let kinds =
        (0..MAX_TRACKED_PARAMS).fold(whole.concrete(), |k, slot| k | whole.param_kinds(slot));
    Some(map_key_taint(elements, |t| {
        t.intersection(whole)
            | t.labels()
                .difference(whole.label_slots())
                .restrict_to(kinds)
    }))
}

fn map_key_taint(
    keys: crate::flow_state::KeyTaint,
    f: impl Fn(Taint) -> Taint,
) -> crate::flow_state::KeyTaint {
    crate::flow_state::KeyTaint {
        rest: f(keys.rest),
        keys: keys.keys.into_iter().map(|(k, t)| (k, f(t))).collect(),
        spread: keys.spread,
        rest_parts: Taint::NONE,
    }
}

fn call_returned_part(
    call: &Expr,
    part: ReturnedPart,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<crate::flow_state::KeyTaint> {
    if !db.taint_analysis() {
        return None;
    }
    match &call.kind {
        ExprKind::FunctionCall(fc) => {
            let name = fc.name.kind.function_ref(db, file)?;
            if callee_closure(&fc.name, ctx, db, file).is_some() {
                return None;
            }
            let (_, func) = name.find(db, file).filter(|(_, f)| {
                !f.is_taint_source
                    && f.taint.is_none()
                    && CalleeBody::of(f.location.as_ref(), file) == CalleeBody::Summarized
            })?;
            let fqn = func.fqn.as_ref();
            let worth_summary = (crate::db::taint_sources::function_returns_param(db, file, fqn)
                && !demanding_taint(args_value_taint(&fc.args, ctx, db, file), ctx).is_empty())
                || crate::db::taint_sources::function_reads_source(db, file, fqn);
            if !worth_summary {
                return None;
            }
            let summary = crate::db::function_taint_summary(db, file, fqn)?;
            let found = summary_part(&summary, part)?;
            Some(resolve_part(
                found,
                &summary,
                None,
                &func.params,
                &fc.args,
                ctx,
                db,
                file,
            ))
        }
        ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) => {
            let ExprKind::Identifier(method_name) = &mc.method.kind else {
                return None;
            };
            // A tainted object's methods may return its data under any key.
            let receiver = expr_taint(&mc.object, ctx, db, file);
            let method_lower = crate::util::php_ident_lowercase(method_name.as_ref());
            let recv_ty =
                crate::expr::assignment::resolve_chained_receiver_type(&mc.object, ctx, db, file)?;
            let mut found: Option<crate::flow_state::KeyTaint> = None;
            for atom in &recv_ty.types {
                let mir_types::Atomic::TNamedObject { fqcn, .. } = atom else {
                    continue;
                };
                let here = crate::db::Fqcn::from_str(db, fqcn.as_ref());
                let part = method_part(
                    here,
                    &method_lower,
                    &mc.args,
                    Some(&mc.object),
                    part,
                    ctx,
                    db,
                    file,
                )?;
                found = Some(match found {
                    Some(acc) => acc.union(&part),
                    None => part,
                });
            }
            found.map(|keys| map_key_taint(keys, |taint| taint | receiver))
        }
        ExprKind::StaticMethodCall(smc) => {
            let (Some(resolved), ExprKind::Identifier(method_name)) =
                (smc.class.kind.resolve_name_ref(db, file), &smc.method.kind)
            else {
                return None;
            };
            let fqcn = match resolved.as_str() {
                "self" | "static" => ctx.self_fqcn.clone().or_else(|| ctx.static_fqcn.clone())?,
                "parent" => ctx.parent_fqcn.clone()?,
                s => std::sync::Arc::from(s),
            };
            let forwards_this = ["self", "static", "parent"]
                .iter()
                .any(|k| resolved.eq_ignore_ascii_case(k));
            let this_receiver = forwards_this.then(|| Expr {
                kind: ExprKind::Variable("this".into()),
                span: smc.class.span,
            });
            method_part(
                crate::db::Fqcn::from_str(db, fqcn.as_ref()),
                &crate::util::php_ident_lowercase(method_name.as_ref()),
                &smc.args,
                this_receiver.as_ref(),
                part,
                ctx,
                db,
                file,
            )
        }
        _ => None,
    }
}

fn summary_part(summary: &TaintSummary, part: ReturnedPart) -> Option<crate::flow_state::KeyTaint> {
    let keys = match part {
        ReturnedPart::Keys => summary.return_keys,
        ReturnedPart::ElementKeys => summary.return_element_keys,
        ReturnedPart::Elements => {
            return match &summary.return_elements {
                ReturnElements::Known(elements) => Some((**elements).clone()),
                _ => None,
            };
        }
    };
    match keys {
        ReturnKeys::Exact(keys) => Some(crate::flow_state::KeyTaint {
            rest: keys,
            ..Default::default()
        }),
        _ => None,
    }
}

/// [`summary_part`] at a call, a spread slot read by key from an argument with tracked keys.
#[allow(clippy::too_many_arguments)]
fn resolve_part(
    found: crate::flow_state::KeyTaint,
    summary: &TaintSummary,
    receiver: Option<&Expr>,
    params: &[mir_codebase::DeclaredParam],
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> crate::flow_state::KeyTaint {
    let resolve = |taint: Taint| {
        resolve_labels(taint, |slot| {
            summary.slot_taint(slot, receiver, params, args, ctx, db, file)
        })
    };
    type SpreadArg<'e> = (usize, Option<&'e Expr>, Option<crate::flow_state::KeyTaint>);
    let spread_args: Vec<SpreadArg> = (0..MAX_TRACKED_PARAMS)
        .filter(|slot| !found.spread.param_kinds(*slot).is_empty())
        .map(|slot| {
            let exprs = param_arg_exprs(params, args, slot);
            let arg = match exprs.as_slice() {
                [arg]
                    if params.get(slot).is_some_and(|p| !p.is_variadic)
                        && !args.iter().any(|a| a.unpack()) =>
                {
                    Some(*arg)
                }
                _ => None,
            };
            let keys =
                arg.and_then(|arg| crate::expr::assignment::value_key_taints(arg, ctx, db, file));
            (slot, arg, keys)
        })
        .collect();
    let element = |value: Taint, key: Option<mir_types::Name>| {
        let held = resolve(value.difference(found.spread));
        spread_args.iter().fold(held, |acc, (slot, arg, keys)| {
            let kinds = value.param_kinds(*slot);
            if kinds.is_empty() {
                return acc;
            }
            let part = match (arg, key, keys) {
                // A spread label the argument holds stays one in the result, read by key later.
                (Some(_), Some(key), Some(keys)) if !keys.spread.is_empty() => keys.get(key),
                (Some(arg), Some(key), Some(_)) => {
                    super::summaries::arg_element_taint(arg, key, ctx, db, file)
                }
                (Some(_), None, Some(keys)) => keys.rest,
                // An object returned unchanged keeps its properties apart.
                (Some(arg), _, None)
                    if returned_object_arg(summary, *slot, params, args, ctx).is_some() =>
                {
                    expr_taint(arg, ctx, db, file)
                }
                (Some(arg), _, None) => value_taint(arg, ctx, db, file),
                (None, ..) => resolve(Taint::label(*slot, kinds)),
            };
            acc | part.restrict_to(kinds)
        })
    };
    // An argument the caller holds whole, or whose array spreads one, stays spread in the result.
    let spread = spread_args
        .iter()
        .fold(Taint::NONE, |acc, (_, arg, keys)| match (arg, keys) {
            (_, Some(keys)) => acc | keys.spread,
            (Some(arg), None) => match &unwrap_parens(arg).kind {
                ExprKind::Variable(name) => acc | ctx.param_wholes(name),
                _ => acc,
            },
            (None, None) => acc,
        });
    let mut names: Vec<mir_types::Name> = found.keys.iter().map(|(k, _)| *k).collect();
    for (_, _, keys) in &spread_args {
        for (key, _) in keys.iter().flat_map(|keys| &keys.keys) {
            if !names.contains(key) {
                names.push(*key);
            }
        }
    }
    let keys: Vec<(mir_types::Name, Taint)> = names
        .into_iter()
        .map(|key| (key, element(found.get(key), Some(key))))
        .collect();
    let rest = element(found.rest, None);
    let held = keys.iter().fold(rest, |acc, (_, t)| acc | *t).label_slots();
    crate::flow_state::KeyTaint {
        rest,
        keys,
        spread: spread.intersection(held),
        rest_parts: Taint::NONE,
    }
}

/// What `class::method`'s summary says of the array it returns, over every implementation an
/// abstract declaration has.
#[allow(clippy::too_many_arguments)]
fn method_part(
    class: crate::db::Fqcn<'_>,
    method_lower: &str,
    args: &[php_ast::owned::Arg],
    receiver: Option<&Expr>,
    part: ReturnedPart,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<crate::flow_state::KeyTaint> {
    let (owner, m) = crate::db::find_method_respecting_precedence(db, class, method_lower)?;
    if m.is_taint_source || m.taint.is_some() || !is_user_code(m.location.as_ref()) {
        return None;
    }
    let implementations =
        crate::db::taint_sources::method_implementations(db, class.name(db).as_str(), method_lower);
    if !implementations.is_empty() {
        let mut found: Option<crate::flow_state::KeyTaint> = None;
        for implementor in implementations.iter() {
            let here = crate::db::Fqcn::from_str(db, implementor.as_str());
            let part = method_part(here, method_lower, args, receiver, part, ctx, db, file)?;
            found = Some(match found {
                Some(acc) => acc.union(&part),
                None => part,
            });
        }
        return found;
    }
    let summarized = CalleeBody::of(m.location.as_ref(), file) == CalleeBody::Summarized
        && !m.is_abstract
        && !crate::db::is_interface(db, owner.as_ref());
    // As for the value: a summary only matters when the call can return tainted data.
    let worth_summary = || {
        (crate::db::taint_sources::method_returns_param(db, file, owner.as_ref(), method_lower)
            && !demanding_taint(args_value_taint(args, ctx, db, file), ctx).is_empty())
            || (receiver_demands_summary(receiver, ctx, db, file)
                && crate::db::taint_sources::method_returns_prop(
                    db,
                    file,
                    owner.as_ref(),
                    method_lower,
                ))
            || crate::db::taint_sources::method_reads_source(db, file, owner.as_ref(), method_lower)
    };
    if !summarized || !worth_summary() {
        return None;
    }
    let summary = crate::db::method_taint_summary(db, file, owner.as_ref(), method_lower)?;
    let found = summary_part(&summary, part)?;
    Some(resolve_part(
        found, &summary, receiver, &m.params, args, ctx, db, file,
    ))
}

/// Per-key taint of `compact('a', 'b')`: each named variable under its own name, nothing else.
pub fn compact_key_taints(
    fc: &php_ast::owned::FunctionCallExpr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<crate::flow_state::KeyTaint> {
    if fc.args.is_empty() || fc.args.iter().any(|a| a.unpack() || a.name.is_some()) {
        return None;
    }
    let function = fc.name.kind.function_ref(db, file)?;
    if !function
        .global_name(db, file)?
        .eq_ignore_ascii_case("compact")
    {
        return None;
    }
    let mut keys = crate::flow_state::KeyTaint::default();
    for arg in &fc.args {
        let ExprKind::String(name) = &unwrap_parens(arg.value()?).kind else {
            return None;
        };
        keys.set(
            mir_types::Name::new(name.as_str()),
            ctx.var_taint(name.as_str()),
        );
    }
    Some(keys)
}
