use super::*;
use crate::ast_ext::ArgExt as _;
use crate::ast_ext::ByteStringExt as _;
use crate::ast_ext::FunctionRefExt as _;
use crate::ast_ext::NameBareExt as _;
use crate::ast_ext::NameResolveExt as _;

/// Union of the kinds named by taint annotations (`html`, `sql`, `input`, ...).
pub(super) fn named_kinds(names: &[std::sync::Arc<str>]) -> Taint {
    names.iter().fold(Taint::NONE, |acc, name| {
        acc | match name.as_ref() {
            "input" | "text" => Taint::ALL,
            "has_quotes" => Taint::HTML | Taint::SQL,
            other => taint_sink_kind(other),
        }
    })
}

/// What an `@taint-source` callee returns.
fn source_kinds(annotations: Option<&mir_codebase::TaintAnnotations>) -> Taint {
    match annotations {
        Some(a) if !a.source.is_empty() => named_kinds(&a.source),
        _ => Taint::ALL,
    }
}

/// A return type whose values can't carry a payload into a sink.
pub(super) fn return_drops_taint(ty: &mir_types::Type) -> bool {
    use mir_types::Atomic;
    ty.is_void()
        || ty.is_never()
        || is_injection_safe_type(ty)
        || ty.types.iter().all(|a| match a {
            Atomic::TNamedObject { fqcn, .. } => !is_iterator_class(fqcn.as_ref()),
            _ => matches!(
                a,
                Atomic::TStaticObject { .. }
                    | Atomic::TSelf { .. }
                    | Atomic::TParent { .. }
                    | Atomic::TClosure { .. }
                    | Atomic::TObject
                    | Atomic::TObjectShape { .. }
            ),
        })
}

/// Builtin classes whose instances hand out the arrays and iterators they are built from.
/// PHP 8.5's URL parsers, whose objects carry the URL they were built from.
const URI_CLASSES: &[&str] = &["Uri\\Rfc3986\\Uri", "Uri\\WhatWg\\Url"];

pub fn is_uri_class(fqcn: &str) -> bool {
    let fqcn = fqcn.trim_start_matches('\\');
    URI_CLASSES
        .iter()
        .any(|class| fqcn.eq_ignore_ascii_case(class))
}

const ITERATOR_WRAPPERS: &[&str] = &[
    "ArrayObject",
    "ArrayIterator",
    "RecursiveArrayIterator",
    "IteratorIterator",
    "LimitIterator",
    "InfiniteIterator",
    "NoRewindIterator",
    "CachingIterator",
    "CallbackFilterIterator",
    "RecursiveCallbackFilterIterator",
    "RecursiveIteratorIterator",
    "RegexIterator",
    "ParentIterator",
];

/// A class whose instances hand out the values they were built from.
fn is_iterator_class(fqcn: &str) -> bool {
    let name = fqcn.trim_start_matches('\\');
    ["Generator", "Iterator", "IteratorAggregate", "Traversable"]
        .iter()
        .chain(ITERATOR_WRAPPERS)
        .any(|class| name.eq_ignore_ascii_case(class))
}

/// Taint of `new` on a builtin iterator wrapper: the data it is built from.
fn iterator_wrapper_taint(
    new: &php_ast::owned::NewExpr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    if new.args.is_empty() {
        return Taint::NONE;
    }
    let Some(resolved) = new.class.kind.resolve_name_ref(db, file) else {
        return Taint::NONE;
    };
    let class = match resolved.as_str() {
        "self" | "static" => ctx.self_fqcn.clone(),
        "parent" => ctx.parent_fqcn.clone(),
        resolved => Some(std::sync::Arc::from(resolved)),
    };
    let built_in = class.is_some_and(|class| {
        crate::db::find_method_in_chain(db, crate::db::Fqcn::from_str(db, &class), "__construct")
            .is_some_and(|(owner, _)| {
                ITERATOR_WRAPPERS
                    .iter()
                    .chain(URI_CLASSES)
                    .any(|wrapper| owner.trim_start_matches('\\').eq_ignore_ascii_case(wrapper))
            })
    });
    if built_in {
        args_taint(&new.args, ctx, db, file)
    } else {
        Taint::NONE
    }
}

/// Laravel's `request('key')` helper, not a project function of the same name.
pub fn is_laravel_request_helper_call(
    fc: &php_ast::owned::FunctionCallExpr,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> bool {
    let Some(name) = fc.name.kind.function_ref(db, file) else {
        return false;
    };
    let lower_name = name
        .global_name(db, file)
        .map_or_else(String::new, crate::util::php_ident_lowercase);
    crate::frameworks::laravel::is_request_helper_source(db, &lower_name, &fc.args)
        && !name.find(db, file).is_some_and(|(_, func)| {
            CalleeBody::of(func.location.as_ref(), file) == CalleeBody::Summarized
        })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CalleeBody {
    /// Abstract, interface or stub: only annotations describe it.
    None,
    Dependency,
    Summarized,
}

impl CalleeBody {
    pub(crate) fn of(location: Option<&mir_types::Location>, from: &str) -> CalleeBody {
        match location {
            Some(loc) if crate::stubs::is_stub_path(loc.file.as_ref()) => CalleeBody::None,
            Some(loc) if is_dependency_of(loc.file.as_ref(), from) => CalleeBody::Dependency,
            Some(_) => CalleeBody::Summarized,
            None => CalleeBody::None,
        }
    }
}

/// Taint the object `receiver` evaluates to holds in property `prop`.
pub(super) fn receiver_prop_taint(
    receiver: Option<&Expr>,
    prop: mir_types::Name,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    let Some(receiver) = receiver else {
        return Taint::NONE;
    };
    match &unwrap_parens(receiver).kind {
        ExprKind::Variable(var) => {
            ctx.prop_taint(var, prop.as_str()) | param_receiver_prop_taint(var, prop, ctx, db)
        }
        ExprKind::New(new) => constructed_prop_taint(new, prop.as_str(), ctx, db, file),
        _ => fluent_param_prop_taint(receiver, prop, ctx, db, file).unwrap_or_else(|| {
            object_prop_taints(receiver, ctx, db, file)
                .into_iter()
                .filter(|(name, _)| *name == prop)
                .fold(Taint::NONE, |acc, (_, taint)| acc | taint)
        }),
    }
}

/// While summarizing, the label of `prop` of the parameter object `var` holds whole.
fn param_receiver_prop_taint(
    var: &str,
    prop: mir_types::Name,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
) -> Taint {
    if !is_concrete_param_receiver(var, ctx, db) {
        return Taint::NONE;
    }
    param_prop_labels(var, prop, ctx.var_taint(var), ctx)
}

/// Whether `var` holds a parameter's object whole, of a concrete class rather than an interface.
fn is_concrete_param_receiver(var: &str, ctx: &FlowState, db: &dyn crate::db::MirDatabase) -> bool {
    if !ctx.summarizing_taint || ctx.param_wholes(var).is_empty() {
        return false;
    }
    let ty = ctx.get_var(var);
    !ty.types.is_empty()
        && ty.types.iter().all(|atom| match atom {
            mir_types::Atomic::TNamedObject { fqcn, .. } => {
                crate::db::find_class_like(db, crate::db::Fqcn::from_str(db, fqcn))
                    .is_some_and(|class| !class.is_abstract() && !class.is_trait())
            }
            _ => false,
        })
}

/// Whether `expr` is a concrete parameter receiver, or a chain of its summarized methods each
/// returning an object of the same class, such as a `with*()` returning a changed clone.
pub(super) fn is_fluent_param_receiver(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> bool {
    // Find the root before resolving any hop, so a chain off a `new` costs one walk.
    let mut hops = Vec::new();
    let mut current = unwrap_parens(expr);
    let root = loop {
        match &current.kind {
            ExprKind::Variable(var) => break var,
            ExprKind::MethodCall(mc) => {
                hops.push(mc);
                current = &mc.object;
            }
            _ => return false,
        }
    };
    if !is_concrete_param_receiver(root, ctx, db) {
        return false;
    }
    let mut ty = ctx.get_var(root);
    for mc in hops.into_iter().rev() {
        let ExprKind::Identifier(name) = &mc.method.kind else {
            return false;
        };
        let [mir_types::Atomic::TNamedObject { fqcn: class, .. }] = ty.types.as_slice() else {
            return false;
        };
        let lower = crate::util::php_ident_lowercase(name);
        let here = crate::db::Fqcn::from_str(db, class.as_ref());
        let Some((_, m)) = crate::db::find_method_respecting_precedence(db, here, &lower) else {
            return false;
        };
        let Some(ret) = m.return_type.as_deref() else {
            return false;
        };
        let same_class = !ret.types.is_empty()
            && ret.types.iter().all(|atom| match atom {
                mir_types::Atomic::TStaticObject { .. } | mir_types::Atomic::TSelf { .. } => true,
                mir_types::Atomic::TNamedObject { fqcn, .. } => fqcn == class,
                _ => false,
            });
        if !same_class
            || m.is_abstract
            || CalleeBody::of(m.location.as_ref(), file) != CalleeBody::Summarized
        {
            return false;
        }
        ty = ret.clone();
    }
    true
}

/// Taint the object `receiver` evaluates to holds under `key` of property `prop`.
pub(super) fn receiver_prop_key_taint(
    receiver: Option<&Expr>,
    prop: mir_types::Name,
    key: mir_types::Name,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    match receiver.map(|r| &unwrap_parens(r).kind) {
        Some(ExprKind::Variable(var)) => ctx
            .prop_key_taint(var, prop.as_str(), key)
            .unwrap_or_else(|| ctx.prop_taint(var, prop.as_str())),
        _ => receiver_prop_taint(receiver, prop, ctx, db, file),
    }
}

/// Taint the object `expr` evaluates to holds in each instance property.
pub fn object_prop_taints(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Vec<(mir_types::Name, Taint)> {
    // Recurses once per call in a fluent chain, through the receiver's returned properties.
    crate::recursion::ensure_stack(|| own_object_prop_taints(expr, ctx, db, file))
}

fn own_object_prop_taints(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Vec<(mir_types::Name, Taint)> {
    match &unwrap_parens(expr).kind {
        ExprKind::Variable(var) => {
            let var = mir_types::Name::from(var.trim_start_matches('$'));
            ctx.tainted_props
                .iter()
                .filter(|((object, _), _)| *object == var)
                .map(|((_, prop), taint)| (*prop, *taint))
                .collect()
        }
        ExprKind::New(new) => constructed_prop_taints(new, ctx, db, file),
        ExprKind::PropertyAccess(pa) | ExprKind::NullsafePropertyAccess(pa) => {
            held_object_prop_taints(pa, ctx, db, file)
        }
        ExprKind::Clone(inner) => object_prop_taints(inner, ctx, db, file),
        ExprKind::Ternary(t) => {
            let mut props =
                object_prop_taints(t.then_expr.as_ref().unwrap_or(&t.condition), ctx, db, file);
            props.extend(object_prop_taints(&t.else_expr, ctx, db, file));
            props
        }
        ExprKind::NullCoalesce(nc) => {
            let mut props = object_prop_taints(&nc.left, ctx, db, file);
            props.extend(object_prop_taints(&nc.right, ctx, db, file));
            props
        }
        ExprKind::FunctionCall(_)
        | ExprKind::MethodCall(_)
        | ExprKind::NullsafeMethodCall(_)
        | ExprKind::StaticMethodCall(_) => returned_prop_taints(expr, ctx, db, file),
        _ => Vec::new(),
    }
}

/// What the object held in `$var->prop` has in its own properties: kept as `prop->inner` keys
/// of `$var`, and for `$this`, what the class's methods store there.
fn held_object_prop_taints(
    pa: &php_ast::owned::PropertyAccessExpr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Vec<(mir_types::Name, Taint)> {
    let ExprKind::Variable(var) = &unwrap_parens(&pa.object).kind else {
        return Vec::new();
    };
    let Some(prop) = crate::expr::helpers::extract_string_from_expr(&pa.property) else {
        return Vec::new();
    };
    let var = mir_types::Name::from(var.trim_start_matches('$'));
    let prefix = format!("{prop}->");
    let inner = |key: &str| key.strip_prefix(&prefix).map(mir_types::Name::new);
    let mut out: Vec<(mir_types::Name, Taint)> = ctx
        .tainted_props
        .iter()
        .filter(|((object, _), _)| *object == var)
        .filter_map(|((_, key), taint)| Some((inner(key.as_str())?, *taint)))
        .collect();
    if var.as_str() == "this" && !ctx.is_local_prop("this", &prop) {
        if let Some(class) = ctx.self_fqcn.as_deref() {
            let key = crate::db::taint_sources::prop_key(&prop, false);
            for (owner, method) in
                crate::db::taint_sources::class_property_writers(db, file, class, key)
            {
                let Some(summary) =
                    crate::db::method_taint_summary(db, file, owner.as_str(), method.as_str())
                else {
                    continue;
                };
                for (key, taint) in &summary.prop_writes {
                    if let Some(inner) = inner(key.as_str()) {
                        out.push((inner, taint.concrete()));
                    }
                }
            }
        }
    }
    out.retain(|(_, taint)| !taint.is_empty());
    out
}

/// Properties of the object `value` evaluates to, as keys of the property `prop` storing it.
pub fn nested_prop_taints(
    prop: &str,
    value: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Vec<(mir_types::Name, Taint)> {
    if !matches!(
        unwrap_parens(value).kind,
        ExprKind::New(_)
            | ExprKind::Variable(_)
            | ExprKind::PropertyAccess(_)
            | ExprKind::MethodCall(_)
            | ExprKind::StaticMethodCall(_)
            | ExprKind::FunctionCall(_)
    ) {
        return Vec::new();
    }
    object_prop_taints(value, ctx, db, file)
        .into_iter()
        // One level deep: an object inside a held object is followed no further.
        .filter(|(inner, taint)| !inner.as_str().contains("->") && !taint.is_empty())
        .map(|(inner, taint)| (mir_types::Name::new(&format!("{prop}->{inner}")), taint))
        .collect()
}

/// Taint an inline `new` leaves in `prop` of the object it creates.
fn constructed_prop_taint(
    new: &php_ast::owned::NewExpr,
    prop: &str,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    constructed_prop_taints(new, ctx, db, file)
        .into_iter()
        .filter(|(name, _)| name.as_str() == prop)
        .fold(Taint::NONE, |acc, (_, taint)| acc | taint)
}

/// Whether the object `receiver` evaluates to holds source data worth a callee
/// summary; while summarizing, `$this` does too, as its property labels stand
/// for data its callees may sink or return.
pub(super) fn receiver_demands_summary(
    receiver: Option<&Expr>,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> bool {
    match receiver.map(|r| &unwrap_parens(r).kind) {
        Some(ExprKind::Variable(_)) if !ctx.summarizing_taint && ctx.tainted_props.is_empty() => {
            false
        }
        Some(ExprKind::Variable(var)) => {
            let var = mir_types::Name::from(var.trim_start_matches('$'));
            (ctx.summarizing_taint
                && (var.as_str() == "this" || is_concrete_param_receiver(var.as_str(), ctx, db)))
                || ctx
                    .tainted_props
                    .iter()
                    .any(|((object, _), taint)| *object == var && !taint.concrete().is_empty())
        }
        Some(ExprKind::New(new)) => constructed_prop_taints(new, ctx, db, file)
            .iter()
            .any(|(_, taint)| !taint.concrete().is_empty()),
        Some(ExprKind::PropertyAccess(pa) | ExprKind::NullsafePropertyAccess(pa)) => {
            held_object_prop_taints(pa, ctx, db, file)
                .iter()
                .any(|(_, taint)| !demanding_taint(*taint, ctx).is_empty())
        }
        Some(
            ExprKind::FunctionCall(_)
            | ExprKind::MethodCall(_)
            | ExprKind::NullsafeMethodCall(_)
            | ExprKind::StaticMethodCall(_),
        ) => receiver.is_some_and(|r| {
            is_fluent_param_receiver(r, ctx, db, file)
                || returned_prop_taints(r, ctx, db, file)
                    .iter()
                    .any(|(_, taint)| !demanding_taint(*taint, ctx).is_empty())
        }),
        _ => false,
    }
}

/// The part of an argument's taint worth inferring a callee summary for:
/// parameter labels only matter while a summary is being built.
pub(super) fn demanding_taint(taint: Taint, ctx: &FlowState) -> Taint {
    if ctx.summarizing_taint {
        taint
    } else {
        taint.concrete()
    }
}

/// `$block->render($attributes, $content)` on a core block type fetched by name returns what the
/// block's render callback returns for those arguments.
fn block_render_taint(
    mc: &php_ast::owned::MethodCallExpr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<Taint> {
    if ctx.block_types.is_empty() {
        return None;
    }
    let ExprKind::Identifier(method) = &mc.method.kind else {
        return None;
    };
    let ExprKind::Variable(var) = &unwrap_parens(&mc.object).kind else {
        return None;
    };
    if !method.eq_ignore_ascii_case("render") {
        return None;
    }
    let block = ctx
        .block_types
        .get(&mir_types::Name::from(var.trim_start_matches('$')))?;
    let callback = crate::frameworks::wordpress::core_block_render_callback(block)?;
    let f = crate::db::find_function_from(db, file, crate::db::Fqcn::from_str(db, &callback))?;
    is_user_code(f.location.as_ref()).then(|| {
        user_call_taint(
            &f.params,
            &mc.args,
            f.return_type.as_deref(),
            f.taint.as_deref(),
            CalleeBody::of(f.location.as_ref(), file),
            None,
            || crate::db::taint_sources::function_returns_param(db, file, f.fqn.as_ref()),
            || false,
            || crate::db::taint_sources::function_reads_source(db, file, f.fqn.as_ref()),
            || crate::db::function_taint_summary(db, file, f.fqn.as_ref()),
            ctx,
            db,
            file,
        )
    })
}

/// Taint of a call to user code, from the callee's annotations and inferred summary.
#[allow(clippy::too_many_arguments)]
pub(super) fn user_call_taint(
    params: &[mir_codebase::DeclaredParam],
    args: &[php_ast::owned::Arg],
    return_type: Option<&mir_types::Type>,
    annotations: Option<&mir_codebase::TaintAnnotations>,
    body: CalleeBody,
    receiver: Option<&Expr>,
    returns_param: impl FnOnce() -> bool,
    returns_prop: impl FnOnce() -> bool,
    reads_source: impl FnOnce() -> bool,
    summary: impl FnOnce() -> Option<TaintSummary>,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    let args = &*forwarded_args(args, ctx);
    if return_type.is_some_and(return_drops_taint) {
        return Taint::NONE;
    }
    let arg_taint = |index| param_arg_taint(params, args, index, ctx, db, file);
    // Inferring a summary only pays off when it can return source data, tainted
    // arguments or the receiver's tainted properties.
    let worth_summary = || {
        (returns_param() && !demanding_taint(args_value_taint(args, ctx, db, file), ctx).is_empty())
            || (receiver_demands_summary(receiver, ctx, db, file) && returns_prop())
            || reads_source()
    };
    let mut taint = match body {
        CalleeBody::Summarized if worth_summary() => summary().map_or(Taint::NONE, |s| {
            // A spread may leave out or bind any parameter.
            let spread = args.iter().any(|a| a.unpack());
            let ruled_out = s.sources_ruled_out(|param| {
                let bound = param_arg_exprs(params, args, param);
                !spread && !bound.is_empty() && bound.iter().all(|e| arg_is_non_null(e, ctx))
            }) | s.flags_ruled_out(|param| {
                if spread {
                    return None;
                }
                arg_flag(params, args, param, ctx)
            });
            resolve_labels(s.returns.difference(ruled_out), |slot| {
                s.slot_taint(slot, receiver, params, args, ctx, db, file)
            })
        }),
        CalleeBody::Dependency => args_value_taint(args, ctx, db, file),
        _ => Taint::NONE,
    };
    let Some(annotations) = annotations else {
        return taint;
    };
    for name in &annotations.flow_params {
        if let Some(index) = params.iter().position(|p| p.name.as_ref() == name.as_ref()) {
            taint |= arg_taint(index);
        }
    }
    let escaped = named_kinds(&annotations.escape);
    let unescaped = named_kinds(&annotations.unescape);
    // An annotated escaper or decoder without a body to summarize passes its arguments through.
    if body == CalleeBody::None && annotations.flow_params.is_empty() {
        taint = args_taint(args, ctx, db, file);
    }
    taint.without(escaped).restore(unescaped)
}

/// The object variable a call passes for parameter slot `slot` when the callee returns it unchanged.
pub(super) fn returned_object_arg<'a>(
    summary: &TaintSummary,
    slot: usize,
    params: &[mir_codebase::DeclaredParam],
    args: &'a [php_ast::owned::Arg],
    ctx: &FlowState,
) -> Option<&'a Expr> {
    if slot >= params.len() || !summary.return_parts.intersects(Taint::param(slot)) {
        return None;
    }
    let [arg] = param_arg_exprs(params, args, slot)[..] else {
        return None;
    };
    let ExprKind::Variable(var) = &unwrap_parens(arg).kind else {
        return None;
    };
    let ty = ctx.get_var(var);
    (!ty.types.is_empty() && holds_only_objects(&ty)).then_some(arg)
}

/// Whether what a call passes for parameter `param` is truthy, its default when left out.
fn arg_flag(
    params: &[mir_codebase::DeclaredParam],
    args: &[php_ast::owned::Arg],
    param: usize,
    ctx: &FlowState,
) -> Option<bool> {
    let bound = param_arg_exprs(params, args, param);
    match bound.as_slice() {
        [] => match params.get(param)?.default_text.as_deref()? {
            d if d.eq_ignore_ascii_case("true") => Some(true),
            d if d.eq_ignore_ascii_case("false") || d.eq_ignore_ascii_case("null") => Some(false),
            _ => None,
        },
        [arg] => match &unwrap_parens(arg).kind {
            ExprKind::Bool(value) => Some(*value),
            ExprKind::Null => Some(false),
            ExprKind::Int(value) => Some(*value != 0),
            ExprKind::String(value) => Some(!value.is_empty() && value.as_str() != "0"),
            ExprKind::Array(elements) => Some(!elements.is_empty()),
            ExprKind::Variable(name) => known_truthiness(&ctx.get_var(name)),
            _ => None,
        },
        _ => None,
    }
}

/// Whether every value of a type is truthy, or every one falsy.
fn known_truthiness(ty: &mir_types::Type) -> Option<bool> {
    if ty.types.is_empty() || ty.possibly_undefined {
        return None;
    }
    match (ty.can_be_truthy(), ty.can_be_falsy()) {
        (true, false) => Some(true),
        (false, true) => Some(false),
        _ => None,
    }
}

/// The one bool a type can be.
pub(crate) fn known_bool(ty: &mir_types::Type) -> Option<bool> {
    match ty.types.as_slice() {
        [mir_types::Atomic::TTrue] => Some(true),
        [mir_types::Atomic::TFalse] => Some(false),
        _ => None,
    }
}

/// What by-ref parameter `param` holds when a user callee returns, whether it wrote source data
/// there or sanitized the argument; `None` when no summary is worth running.
#[allow(clippy::too_many_arguments)]
pub fn byref_output_taint(
    param: usize,
    argument_tainted: bool,
    location: impl FnOnce() -> Option<mir_types::Location>,
    params: &[mir_codebase::DeclaredParam],
    args: &[php_ast::owned::Arg],
    receiver: Option<&Expr>,
    reads_source: impl FnOnce() -> bool,
    summary: impl FnOnce() -> Option<TaintSummary>,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<ByrefOutput> {
    if !db.taint_analysis()
        || CalleeBody::of(location().as_ref(), file) != CalleeBody::Summarized
        || !(argument_tainted
            || reads_source()
            || receiver_demands_summary(receiver, ctx, db, file))
    {
        return None;
    }
    let summary = summary()?;
    let resolve = |taint: Taint| {
        resolve_labels(taint, |slot| {
            summary.slot_taint(slot, receiver, params, args, ctx, db, file)
        })
    };
    let out = summary.out_param_keys(param);
    let keys = out.map(|out| {
        out.keys
            .iter()
            .map(|(key, taint)| (*key, resolve(*taint)))
            .collect()
    });
    Some(ByrefOutput {
        whole: resolve(summary.out_param(param)),
        keys,
        added: out.map_or(Taint::NONE, |out| resolve(out.added)),
    })
}

/// What a by-ref argument holds after a call: all of it, and when the callee only wrote some
/// keys of the argument, what each of those holds.
pub struct ByrefOutput {
    pub whole: Taint,
    pub keys: Option<Vec<(mir_types::Name, Taint)>>,
    /// Taint every key the callee didn't write may hold besides its own.
    pub added: Taint,
}

/// Strip any number of redundant parens (`((expr))` -> `expr`) — a call
/// target keeps its parens in the AST (`(fn() => ...)()`), unlike most
/// other expression positions.
pub fn unwrap_parens(expr: &Expr) -> &Expr {
    let mut e = expr;
    while let ExprKind::Parenthesized(inner) = &e.kind {
        e = inner;
    }
    e
}

/// Union of the taint every argument of a call carries.
pub fn args_taint(
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    args.iter()
        .filter_map(|a| a.value())
        .fold(Taint::NONE, |acc, v| acc | expr_taint(v, ctx, db, file))
}

/// Taint of the key names a builtin copies out of its array argument into its result.
fn builtin_key_names_taint(
    lower_name: &str,
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
) -> Taint {
    if ctx.key_names.is_empty() {
        return Taint::NONE;
    }
    match lower_name {
        "array_keys" | "array_key_first" | "array_key_last" | "key" | "array_flip"
        | "json_encode" | "http_build_query" | "serialize" | "print_r" | "var_export" => args
            .first()
            .and_then(|a| a.value())
            .map_or(Taint::NONE, |array| key_names_taint(array, ctx)),
        _ => Taint::NONE,
    }
}

/// Taint of the key names of the array `expr` evaluates to.
pub fn key_names_taint(expr: &Expr, ctx: &FlowState) -> Taint {
    match &unwrap_parens(expr).kind {
        ExprKind::Variable(var) if !ctx.key_names.is_empty() => ctx.key_names_taint(var),
        _ => Taint::NONE,
    }
}

/// Taint of an argument or element: the value's own, plus what the object it holds keeps in properties.
pub fn value_taint(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    expr_taint(expr, ctx, db, file) | held_prop_taint(expr, ctx, db, file)
}

/// Whether every value of `ty` is an object, `null` or `false`; untyped values may be objects.
pub(super) fn holds_only_objects(ty: &mir_types::Type) -> bool {
    use mir_types::Atomic;
    ty.types.iter().all(|atom| {
        matches!(
            atom,
            Atomic::TNamedObject { .. }
                | Atomic::TStaticObject { .. }
                | Atomic::TSelf { .. }
                | Atomic::TParent { .. }
                | Atomic::TObject
                | Atomic::TMixed
                | Atomic::TTemplateParam { .. }
                | Atomic::TNull
                | Atomic::TFalse
        )
    })
}

/// Taint the object `expr` evaluates to keeps in its properties.
pub fn held_prop_taint(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    match &unwrap_parens(expr).kind {
        ExprKind::Variable(_) if ctx.tainted_props.is_empty() => Taint::NONE,
        // `string|WP_Error` passed on is the string; only an object's properties go with it.
        ExprKind::Variable(var) if !holds_only_objects(&ctx.get_var(var)) => Taint::NONE,
        _ => object_prop_taints(expr, ctx, db, file)
            .into_iter()
            .fold(Taint::NONE, |acc, (_, taint)| acc | taint),
    }
}

/// Union of the taint every argument of a call passes on, objects' properties included.
pub fn args_value_taint(
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    args.iter()
        .filter_map(|a| a.value())
        .fold(Taint::NONE, |acc, v| {
            acc | value_taint(v, ctx, db, file) | key_names_taint(v, ctx)
        })
}

/// Argument positions whose data a builtin's result is built from; `None` when any argument may contribute.
fn carrying_positions(lower_name: &str) -> Option<&'static [usize]> {
    Some(match lower_name {
        "get_debug_type" | "gettype" | "get_class" | "range" | "random_bytes" => &[],
        // Only the first array contributes values; the rest are compared against them.
        "array_intersect_key"
        | "array_diff_key"
        | "array_intersect_ukey"
        | "array_diff_ukey"
        | "array_diff"
        | "array_diff_assoc"
        | "array_diff_uassoc"
        | "array_udiff"
        | "array_udiff_assoc"
        | "array_intersect"
        | "array_intersect_assoc"
        | "array_intersect_uassoc"
        | "array_uintersect"
        | "array_uintersect_assoc"
        | "substr"
        | "mb_substr"
        | "iconv_substr"
        | "mb_strcut"
        | "str_repeat"
        | "str_split"
        | "mb_str_split"
        | "trim"
        | "ltrim"
        | "rtrim"
        | "chop"
        | "nl2br"
        | "ucwords"
        | "mb_convert_case"
        | "array_slice"
        | "array_chunk"
        | "array_unique"
        | "array_reverse"
        | "array_column"
        | "array_keys"
        | "strstr"
        | "stristr"
        | "strrchr"
        | "preg_quote"
        | "json_decode"
        | "hex2bin"
        | "base_convert"
        | "iterator_to_array"
        | "date"
        | "gmdate"
        | "strftime"
        | "gmstrftime" => &[0],
        "explode" | "array_search" | "preg_split" => &[1],
        "str_pad" | "wordwrap" | "chunk_split" | "array_pad" => &[0, 2],
        "substr_replace" => &[0, 1],
        // The search term or pattern is matched against the subject, never copied into the result.
        "str_replace" | "str_ireplace" | "preg_replace" => &[1, 2],
        "mb_strimwidth" => &[0, 3],
        "array_fill" => &[2],
        _ => return None,
    })
}

/// Taint of a builtin's result: the arguments its value is built from, not the offsets, counts and formats.
fn builtin_args_taint(
    lower_name: &str,
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    let positional = args.iter().all(|a| !a.unpack() && a.name.is_none());
    // Without a format argument it returns a word count, not the words.
    if lower_name == "str_word_count" && positional && args.len() == 1 {
        return Taint::NONE;
    }
    // Every value kept equals a value of each other array: an allowlist of literals.
    if matches!(lower_name, "array_intersect" | "array_intersect_assoc")
        && positional
        && args
            .iter()
            .skip(1)
            .filter_map(|a| a.value())
            .any(|v| holds_only_literal_values(v, ctx))
    {
        return Taint::NONE;
    }
    if lower_name == "array_intersect_key" {
        if let Some(keys) = crate::expr::assignment::intersected_arg_key_taints(args, ctx, db, file)
        {
            return keys.whole();
        }
    }
    match carrying_positions(lower_name) {
        Some(positions) if positional => positions
            .iter()
            .filter_map(|&i| args.get(i)?.value())
            .fold(Taint::NONE, |acc, v| {
                acc | stringified_taint(v, ctx, db, file)
            }),
        _ => args
            .iter()
            .filter_map(|a| a.value())
            .fold(Taint::NONE, |acc, v| {
                acc | stringified_taint(v, ctx, db, file)
            }),
    }
}

fn holds_only_literal_values(expr: &Expr, ctx: &FlowState) -> bool {
    match &unwrap_parens(expr).kind {
        ExprKind::Array(items) => items.iter().all(|item| {
            !item.is_spread()
                && matches!(
                    unwrap_parens(item.value()).kind,
                    ExprKind::String(_) | ExprKind::Int(_) | ExprKind::Float(_)
                )
        }),
        ExprKind::Variable(name) => {
            let ty = ctx.get_var(name.trim_start_matches('$'));
            !ty.types.is_empty()
                && ty.types.iter().all(|atom| match atom {
                    mir_types::Atomic::TKeyedArray {
                        properties,
                        is_open,
                        ..
                    } => {
                        properties.values().all(|p| is_literal_scalar_type(&p.ty))
                            && match &properties.remainder {
                                Some(rest) => is_literal_scalar_type(rest),
                                None => !is_open,
                            }
                    }
                    mir_types::Atomic::TList { value }
                    | mir_types::Atomic::TNonEmptyList { value }
                    | mir_types::Atomic::TArray { value, .. }
                    | mir_types::Atomic::TNonEmptyArray { value, .. } => {
                        is_literal_scalar_type(value)
                    }
                    _ => false,
                })
        }
        _ => false,
    }
}

fn is_literal_scalar_type(ty: &mir_types::Type) -> bool {
    !ty.types.is_empty()
        && ty.types.iter().all(|atom| {
            matches!(
                atom,
                mir_types::Atomic::TLiteralString(_) | mir_types::Atomic::TLiteralInt(_)
            )
        })
}

/// Taint of `expr` converted to a string: an object also yields what its `__toString()` returns.
pub fn stringified_taint(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    expr_taint(expr, ctx, db, file) | to_string_taint(expr, ctx, db, file)
}

fn to_string_taint(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    if !db.taint_analysis() {
        return Taint::NONE;
    }
    let receiver = unwrap_parens(expr);
    let classes: Vec<String> = match &receiver.kind {
        ExprKind::Ternary(t) => {
            let then_expr = t.then_expr.as_ref().unwrap_or(&t.condition);
            return to_string_taint(then_expr, ctx, db, file)
                | to_string_taint(&t.else_expr, ctx, db, file);
        }
        ExprKind::NullCoalesce(nc) => {
            return to_string_taint(&nc.left, ctx, db, file)
                | to_string_taint(&nc.right, ctx, db, file);
        }
        ExprKind::New(_) => produced_object_classes(receiver, db, file),
        ExprKind::Variable(var) => ctx
            .vars
            .get(&mir_types::Name::from(var.trim_start_matches('$')))
            .map(|ty| {
                ty.types
                    .iter()
                    .filter_map(|atom| match atom {
                        mir_types::Atomic::TNamedObject { fqcn, .. } => Some(fqcn.to_string()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        _ => return Taint::NONE,
    };
    classes
        .iter()
        .filter(|class| !class.is_empty())
        .filter_map(|class| {
            method_call_taint(
                crate::db::Fqcn::from_str(db, class),
                "__tostring",
                &[],
                Some(receiver),
                false,
                ctx,
                db,
                file,
            )
        })
        .fold(Taint::NONE, |acc, taint| acc | taint)
}

/// `$obj->prop['key']` written on this path holds what was written, plus the object's own taint.
fn local_prop_element_taint(
    aa: &php_ast::owned::ArrayAccessExpr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<Taint> {
    let ExprKind::PropertyAccess(pa) = &aa.array.kind else {
        return None;
    };
    let ExprKind::Variable(obj_var) = &pa.object.kind else {
        return None;
    };
    let prop = crate::expr::helpers::extract_string_from_expr(&pa.property)?;
    let key = crate::expr::assignment::literal_key_name(aa.index.as_ref())?;
    if let Some(written) = ctx.local_prop_key_taint(obj_var, &prop, key) {
        return Some(written | expr_taint(&pa.object, ctx, db, file));
    }
    let held = ctx.prop_key_taint(obj_var, &prop, key)?;
    // Other methods may store source data in the property, which isn't tracked per key.
    let stored_key = crate::db::taint_sources::prop_key(&prop, false);
    let stored = receiver_classes(&pa.object, ctx, db, file)
        .iter()
        .fold(Taint::NONE, |acc, class| {
            acc | class_property_taint(db, file, class, stored_key)
        });
    Some(held | stored | expr_taint(&pa.object, ctx, db, file))
}

/// Taint of the child elements of render array `$n`: its keys that don't start with `#`.
pub fn child_elements_taint(n: &str, ctx: &FlowState) -> Taint {
    let (listed, rest) = match ctx.key_taints(n) {
        Some(keys) => (
            keys.keys
                .iter()
                .filter(|(key, _)| crate::frameworks::drupal::is_child_key(key.as_str()))
                .fold(Taint::NONE, |acc, (_, taint)| acc | *taint),
            keys.rest,
        ),
        None => (Taint::NONE, ctx.var_taint(n)),
    };
    listed | param_element_labels(n, crate::frameworks::drupal::children_key(), rest, ctx)
}

/// Taint of `$n[key]` for a literal `key`.
fn variable_key_taint(
    n: &str,
    key: mir_types::Name,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
) -> Taint {
    if ctx
        .vars
        .get(&mir_types::Name::from(n))
        .is_some_and(|ty| shape_entry_is_safe(ty, key))
    {
        Taint::NONE
    } else if is_superglobal(n) || is_stored_superglobal(db, n) {
        ctx.key_taints(n).map_or(Taint::ALL, |keys| keys.get(key))
    } else if is_cli_argv(db, n, None) {
        ctx.key_taints(n)
            .map_or(CLI_INPUT_TAINT, |keys| keys.get(key))
    } else {
        param_element_labels(n, key, ctx.key_taint(n, key), ctx)
    }
}

/// The kinds of attacker-controlled data the expression could carry, given the
/// current `FlowState` taint state.
///
/// This is a conservative over-approximation:
/// - Any reference to a superglobal (or an array offset thereof) is tainted.
/// - Any variable that was previously marked tainted in `ctx.tainted_vars` is tainted.
/// - Binary string-concat or arithmetic on tainted operands propagates taint.
/// - Interpolated strings are tainted if any embedded variable is tainted.
/// - A call to a `@taint-source`-annotated function/method is tainted.
/// - A sanitizer (`htmlspecialchars`, `escapeshellarg`, …) removes only its own kinds.
pub fn expr_taint(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    crate::recursion::ensure_stack(|| own_expr_taint(expr, ctx, db, file))
}

fn own_expr_taint(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    if !db.taint_analysis() {
        return Taint::NONE;
    }
    match &expr.kind {
        ExprKind::Variable(name) => {
            let n = name.trim_start_matches('$');
            if is_superglobal(n) || is_stored_superglobal(db, n) {
                return Taint::ALL;
            }
            if is_cli_argv(db, n, None) {
                return CLI_INPUT_TAINT;
            }
            if ctx.tainted_vars.is_empty() && !ctx.has_dynamic_tainted_var_def {
                return Taint::NONE;
            }
            let sym = mir_types::Name::from(n);
            if ctx
                .vars
                .get(&sym)
                .is_some_and(|ty| is_injection_safe_type(ty))
            {
                return Taint::NONE;
            }
            // A variable with no tracked definition may be one `extract()`
            // defined from a tainted array; its name isn't known statically.
            if ctx.has_dynamic_tainted_var_def && !ctx.var_is_defined_sym(sym) {
                return Taint::ALL;
            }
            ctx.tainted_vars.get(&sym).copied().unwrap_or_default()
        }

        // `$$name` where `$name` holds a known literal string resolves to
        // that variable's own taint state.
        ExprKind::VariableVariable(inner) => {
            let Some(var_name) = crate::expr::helpers::extract_simple_var(inner) else {
                return Taint::NONE;
            };
            ctx.get_var(var_name)
                .types
                .iter()
                .fold(Taint::NONE, |acc, atomic| match atomic {
                    mir_types::Atomic::TLiteralString(accessed) => {
                        acc | ctx.var_taint(accessed.as_ref())
                    }
                    _ => acc,
                })
        }

        ExprKind::ArrayAccess(aa) => {
            if let (ExprKind::Variable(name), Some(key)) = (
                &aa.array.kind,
                crate::expr::assignment::literal_key_name(aa.index.as_ref()),
            ) {
                if is_cli_argv(db, name.trim_start_matches('$'), Some(key.as_str())) {
                    return CLI_INPUT_TAINT;
                }
            }
            if is_trusted_superglobal_field(aa) {
                Taint::NONE
            } else if let Some(key) = server_dynamic_key(aa) {
                server_dynamic_read_taint(key, ctx, db, file)
            } else if is_globals_superglobal_alias(aa) {
                Taint::ALL
            } else if let Some(var) = globals_entry(aa) {
                crate::db::global_var_taint(db, file, var, !ctx.skips_global_writers)
            } else if matches!(&aa.array.kind, ExprKind::Variable(name)
                if ctx.get_var(name).types.iter().any(|atom| matches!(atom,
                    mir_types::Atomic::TNamedObject { fqcn, .. } if reads_input_by_offset(db, fqcn.as_ref()))))
            {
                Taint::ALL.without(validated_input_safe_kinds(ctx, aa.index.as_ref()))
            } else if let Some(taint) = offset_get_taint(&aa.array, ctx, db, file) {
                taint | expr_taint(&aa.array, ctx, db, file)
            } else if let (ExprKind::Variable(name), Some(key)) = (
                &aa.array.kind,
                crate::expr::assignment::literal_key_name(aa.index.as_ref()),
            ) {
                variable_key_taint(name.trim_start_matches('$'), key, ctx, db)
            } else if let (ExprKind::Variable(name), true) = (
                &aa.array.kind,
                crate::frameworks::drupal::is_child_key_var(aa.index.as_ref(), ctx),
            ) {
                child_elements_taint(name.trim_start_matches('$'), ctx)
            } else if let (ExprKind::Variable(name), Some(keys)) = (
                &aa.array.kind,
                crate::expr::assignment::one_of_literal_keys(aa.index.as_ref(), ctx),
            ) {
                let n = name.trim_start_matches('$');
                keys.iter().fold(Taint::NONE, |acc, key| {
                    acc | variable_key_taint(n, *key, ctx, db)
                })
            } else if let Some(taint) = local_prop_element_taint(aa, ctx, db, file) {
                taint
            } else {
                expr_taint(&aa.array, ctx, db, file)
            }
        }

        // The error-suppression operator only silences a notice, it doesn't
        // sanitize the value.
        ExprKind::Parenthesized(inner) | ExprKind::ErrorSuppress(inner) => {
            expr_taint(inner, ctx, db, file)
        }

        // Only a simple-variable receiver is tracked, matching prop_refined's
        // narrowing scope.
        ExprKind::PropertyAccess(pa) | ExprKind::NullsafePropertyAccess(pa) => {
            let Some(prop_name) = crate::expr::helpers::extract_string_from_expr(&pa.property)
            else {
                return expr_taint(&pa.object, ctx, db, file);
            };
            if let Some(recv_ty) =
                crate::expr::assignment::resolve_chained_receiver_type(&pa.object, ctx, db, file)
            {
                let is_bag = recv_ty.types.iter().any(|atom| {
                    matches!(atom, mir_types::Atomic::TNamedObject { fqcn, .. }
                        if is_request_bag_property(db, fqcn.as_ref(), &prop_name))
                });
                if is_bag {
                    return Taint::ALL;
                }
                let is_attribute = recv_ty.types.iter().any(|atom| {
                    matches!(atom, mir_types::Atomic::TNamedObject { fqcn, .. }
                        if is_model_attribute(db, fqcn.as_ref(), &prop_name))
                });
                if is_attribute {
                    return Taint::ALL;
                }
                let is_magic_input = recv_ty.types.iter().any(|atom| {
                    matches!(atom, mir_types::Atomic::TNamedObject { fqcn, .. }
                        if is_laravel_request(db, fqcn.as_ref())
                            && crate::db::find_property_in_chain(
                                db,
                                crate::db::Fqcn::from_str(db, fqcn.as_ref()),
                                &prop_name,
                            )
                            .is_none())
                });
                if is_magic_input {
                    let key = php_ast::owned::Expr {
                        kind: ExprKind::String(prop_name.as_str().into()),
                        span: pa.property.span,
                    };
                    return Taint::ALL.without(validated_input_safe_kinds(ctx, Some(&key)));
                }
            }
            // A property of a tainted object (`json_decode($_GET['j'])->name`) is tainted too.
            let own = match &unwrap_parens(&pa.object).kind {
                ExprKind::Variable(obj_var) if ctx.is_local_prop(obj_var, &prop_name) => {
                    return ctx.prop_taint(obj_var, &prop_name)
                        | expr_taint(&pa.object, ctx, db, file);
                }
                ExprKind::Variable(obj_var) => {
                    ctx.prop_taint(obj_var.trim_start_matches('$'), &prop_name)
                }
                ExprKind::New(new) => constructed_prop_taint(new, &prop_name, ctx, db, file),
                _ => receiver_prop_taint(
                    Some(&pa.object),
                    mir_types::Name::from(prop_name.as_str()),
                    ctx,
                    db,
                    file,
                ),
            };
            let classes = receiver_classes(&pa.object, ctx, db, file);
            let declared_safe = !classes.is_empty()
                && classes.iter().all(|class| {
                    crate::db::find_property_in_chain(
                        db,
                        crate::db::Fqcn::from_str(db, class.as_ref()),
                        &prop_name,
                    )
                    .is_some_and(|(_, def)| def.ty.as_deref().is_some_and(is_injection_safe_type))
                });
            if declared_safe {
                return Taint::NONE;
            }
            let key = crate::db::taint_sources::prop_key(&prop_name, false);
            let stored = classes.iter().fold(Taint::NONE, |acc, class| {
                acc | class_property_taint(db, file, class, key)
            });
            let magic = classes
                .iter()
                .filter(|class| {
                    crate::db::find_property_in_chain(
                        db,
                        crate::db::Fqcn::from_str(db, class.as_ref()),
                        &prop_name,
                    )
                    .is_none()
                })
                .fold(Taint::NONE, |acc, class| {
                    acc | magic_member_taint(class, "__get", Some(&pa.object), ctx, db, file)
                });
            let object = match &unwrap_parens(&pa.object).kind {
                ExprKind::Variable(obj_var) => param_prop_labels(
                    obj_var,
                    mir_types::Name::from(prop_name.as_str()),
                    expr_taint(&pa.object, ctx, db, file),
                    ctx,
                ),
                _ => expr_taint(&pa.object, ctx, db, file),
            };
            own | stored | magic | object
        }

        ExprKind::Assign(a) => expr_taint(&a.value, ctx, db, file),

        ExprKind::Binary(op) if op.op == php_ast::ast::BinaryOp::Pipe => {
            expr_taint(&crate::expr::pipe_as_call(op, expr.span), ctx, db, file)
        }

        ExprKind::Binary(op) if yields_number_or_bool(op.op, &op.left, &op.right, ctx) => {
            Taint::NONE
        }

        ExprKind::Binary(op) => {
            let concat = op.op == php_ast::ast::BinaryOp::Concat;
            let operand = |e: &Expr| {
                if concat {
                    stringified_taint(e, ctx, db, file)
                } else {
                    expr_taint(e, ctx, db, file)
                }
            };
            if let Some((prefix, name)) = concat
                .then(|| quoted_identifier(op, ctx, db, file))
                .flatten()
            {
                return operand(prefix) | operand(&op.right) | operand(name).without(Taint::SQL);
            }
            if !concat {
                return operand(&op.left) | operand(&op.right);
            }
            let right = if has_url_query_delimiter(&op.left) {
                operand(&op.right).without(Taint::SSRF)
            } else {
                operand(&op.right)
            };
            let taint = operand(&op.left) | right;
            let taint = if starts_with_fixed_url_origin(&op.left, ctx, db, file) {
                taint.without(Taint::SSRF | Taint::FILE)
            } else {
                taint
            };
            let affixed = |e: &Expr, prefix: bool| {
                let e = unwrap_parens(e);
                let text = match &e.kind {
                    ExprKind::String(s) => Some(s.as_str()),
                    _ => literal_edge(e, prefix),
                };
                text.is_some_and(|text| confines_callable_name(text, prefix))
            };
            if taint.intersects(Taint::CALLABLE)
                && (affixed(&op.left, true) || affixed(&op.right, false))
            {
                taint.without(Taint::CALLABLE)
            } else {
                taint
            }
        }

        ExprKind::UnaryPrefix(u) => match u.op {
            php_ast::ast::UnaryPrefixOp::Negate
            | php_ast::ast::UnaryPrefixOp::Plus
            | php_ast::ast::UnaryPrefixOp::BooleanNot => Taint::NONE,
            _ => expr_taint(&u.operand, ctx, db, file),
        },

        ExprKind::InterpolatedString(_) | ExprKind::Heredoc(_) | ExprKind::ShellExec(_) => {
            use crate::ast_ext::StringPartsExt;
            let mut in_query = false;
            let taint = expr
                .kind
                .string_parts()
                .iter()
                .fold(Taint::NONE, |acc, p| match p {
                    StringPart::Expr(e) if in_query => {
                        acc | stringified_taint(e, ctx, db, file).without(Taint::SSRF)
                    }
                    StringPart::Expr(e) => acc | stringified_taint(e, ctx, db, file),
                    StringPart::Literal(l) => {
                        in_query |= l.as_str().contains(['?', '#']);
                        acc
                    }
                    _ => acc,
                });
            if matches!(expr.kind, ExprKind::ShellExec(_)) {
                return taint;
            }
            let taint = if starts_with_fixed_url_origin(expr, ctx, db, file) {
                taint.without(Taint::SSRF | Taint::FILE)
            } else {
                taint
            };
            if taint.intersects(Taint::CALLABLE)
                && [true, false].into_iter().any(|prefix| {
                    literal_edge(expr, prefix).is_some_and(|t| confines_callable_name(t, prefix))
                })
            {
                taint.without(Taint::CALLABLE)
            } else {
                taint
            }
        }

        // Short ternary (`$x ?: $y`): the true branch's value is the condition itself.
        ExprKind::Ternary(t) => {
            let then_taint = match &t.then_expr {
                Some(then_e) => branch_taint(&t.condition, true, then_e, ctx, db, file),
                None => expr_taint(&t.condition, ctx, db, file),
            };
            then_taint | branch_taint(&t.condition, false, &t.else_expr, ctx, db, file)
        }

        ExprKind::NullCoalesce(nc) => {
            expr_taint(&nc.left, ctx, db, file) | expr_taint(&nc.right, ctx, db, file)
        }

        // Numeric/boolean casts sanitize; string/array/object casts keep the payload.
        ExprKind::Cast(kind, inner) => match kind {
            php_ast::ast::CastKind::Int
            | php_ast::ast::CastKind::Float
            | php_ast::ast::CastKind::Bool => Taint::NONE,
            php_ast::ast::CastKind::String => stringified_taint(inner, ctx, db, file),
            php_ast::ast::CastKind::Array => object_contents_taint(inner, ctx, db, file),
            _ => expr_taint(inner, ctx, db, file),
        },

        ExprKind::Match(m) => {
            let arms_are_conditions =
                matches!(unwrap_parens(&m.subject).kind, ExprKind::Bool(true));
            m.arms.iter().fold(Taint::NONE, |acc, arm| {
                acc | match arm.conditions.as_deref() {
                    Some([condition]) if arms_are_conditions => {
                        branch_taint(condition, true, &arm.body, ctx, db, file)
                    }
                    _ => expr_taint(&arm.body, ctx, db, file),
                }
            })
        }

        // `[$object, 'method']` names the method itself: the object's data can't choose the code.
        ExprKind::Array(elements) if is_object_method_callable(elements, ctx) => {
            value_taint(elements[0].value(), ctx, db, file).without(Taint::CALLABLE)
        }

        // An element's key can carry taint just as much as its value.
        ExprKind::Array(elements) => elements.iter().fold(Taint::NONE, |acc, el| {
            let key = el
                .key
                .as_ref()
                .map_or(Taint::NONE, |k| expr_taint(k, ctx, db, file));
            acc | key | value_taint(el.value(), ctx, db, file)
        }),

        ExprKind::FunctionCall(fc) => {
            if let Some(closure) = callee_closure(&fc.name, ctx, db, file) {
                return closure_call_taint(&closure, &fc.args, ctx, db, file);
            }
            if let Some(name) = fc.name.kind.function_ref(db, file) {
                let lower_name = name
                    .global_name(db, file)
                    .map_or_else(String::new, crate::util::php_ident_lowercase);
                if lower_name == "get_object_vars" {
                    if let Some(object) = crate::taint_guard::positional_arg(&fc.args, 0) {
                        return object_contents_taint(object, ctx, db, file);
                    }
                }
                if matches!(
                    lower_name.as_str(),
                    "getallheaders" | "apache_request_headers"
                ) {
                    return Taint::ALL;
                }
                // A project's own `request()` or `e()` isn't Laravel's helper: read its body instead.
                let is_project_function = || {
                    name.find(db, file).is_some_and(|(_, func)| {
                        CalleeBody::of(func.location.as_ref(), file) == CalleeBody::Summarized
                    })
                };
                if reads_cli_input(db, &lower_name, &fc.args) {
                    return CLI_INPUT_TAINT;
                }
                if ctx.summarizing_taint
                    && matches!(lower_name.as_str(), "func_get_args" | "func_get_arg")
                {
                    return ctx
                        .param_slots
                        .iter()
                        .fold(ctx.var_taint("..."), |acc, p| acc | ctx.var_taint(p));
                }
                if reads_raw_request_body(&lower_name, &fc.args, ctx)
                    || reads_stored_data(db, &lower_name, &fc.args)
                    || reads_client_connection(&lower_name, &fc.args, ctx)
                    || reads_request_header_env(&lower_name, &fc.args)
                    || is_laravel_request_helper_call(fc, db, file)
                {
                    let key = fc.args.first().and_then(|arg| arg.value());
                    return Taint::ALL.without(validated_input_safe_kinds(ctx, key));
                }
                if let Some(taint) = filter_call_taint(&lower_name, &fc.args, ctx, db, file) {
                    return taint;
                }
                if matches!(lower_name.as_str(), "base64_encode" | "bin2hex")
                    && crate::taint_guard::positional_arg(&fc.args, 0)
                        .is_some_and(|arg| is_cryptographic_digest(arg, db, file))
                {
                    return Taint::NONE;
                }
                if let Some(removed) = sanitized_kinds(&lower_name).or_else(|| {
                    crate::frameworks::laravel::sanitized_kinds(db, &lower_name)
                        .filter(|_| !is_project_function())
                }) {
                    return args_taint(&fc.args, ctx, db, file).without(removed)
                        | args_taint(surviving_args(&lower_name, &fc.args), ctx, db, file);
                }
                // A WordPress filter returns the value its callbacks changed; the hook's other arguments are context.
                if let Some(value) =
                    crate::frameworks::wordpress::filtered_value(db, &lower_name, &fc.args)
                {
                    return value.map_or_else(
                        || args_taint(&fc.args, ctx, db, file),
                        |value| expr_taint(value, ctx, db, file),
                    );
                }
                if crate::frameworks::wordpress::passes_query_arg_url(
                    db,
                    &lower_name,
                    &fc.args,
                    ctx,
                ) {
                    return args_taint(&fc.args, ctx, db, file);
                }
                if crate::frameworks::wordpress::handles_upload(db, &lower_name) {
                    return Taint::NONE;
                }
                // A server the client can't choose sends its own response, as `file_get_contents()` reads its own data.
                if crate::frameworks::wordpress::fetches_url(db, &lower_name)
                    && crate::taint_guard::positional_arg(&fc.args, 0)
                        .is_some_and(|url| !expr_taint(url, ctx, db, file).intersects(Taint::SSRF))
                {
                    return Taint::NONE;
                }
                if let Some(removed) =
                    crate::frameworks::wordpress::sanitized_kinds(db, &lower_name)
                {
                    // `sanitize_title()` returns its fallback as given when the title sanitizes to ''.
                    let fallback = match lower_name.as_str() {
                        "sanitize_title" => crate::taint_guard::positional_arg(&fc.args, 1)
                            .map_or(Taint::NONE, |value| expr_taint(value, ctx, db, file)),
                        _ => Taint::NONE,
                    };
                    return fc
                        .args
                        .first()
                        .and_then(|arg| arg.value())
                        .map_or(Taint::NONE, |value| expr_taint(value, ctx, db, file))
                        .without(removed)
                        | fallback;
                }
                let restored = replacement_restored_kinds(&lower_name, &fc.args);
                if lower_name == "preg_replace" {
                    if let Some(safe) = crate::taint_guard::replace_safe_kinds(&fc.args) {
                        return builtin_args_taint(&lower_name, &fc.args, ctx, db, file)
                            .restore(restored.unwrap_or(Taint::NONE))
                            .without(safe)
                            | builtin_key_names_taint(&lower_name, &fc.args, ctx);
                    }
                }
                if let Some(restored) = restored {
                    return builtin_args_taint(&lower_name, &fc.args, ctx, db, file)
                        .restore(restored)
                        | builtin_key_names_taint(&lower_name, &fc.args, ctx);
                }
                if crate::taint_guard::removes_line_breaks(&lower_name, &fc.args) {
                    return builtin_args_taint(&lower_name, &fc.args, ctx, db, file)
                        .without(Taint::HEADER)
                        | builtin_key_names_taint(&lower_name, &fc.args, ctx);
                }
                if let Some(restored) = unescaped_kinds(&lower_name) {
                    return args_taint(&fc.args, ctx, db, file).restore(restored);
                }
                if lower_name == "sscanf"
                    && fc.args.len() == 2
                    && sscanf_text_positions(&fc.args).is_some_and(|p| p.is_empty())
                {
                    return Taint::NONE;
                }
                if let Some(text) = format_text_args(&lower_name, &fc.args) {
                    let before_query = match fc.args.first().and_then(|a| a.value()) {
                        Some(Expr {
                            kind: ExprKind::String(format),
                            ..
                        }) if lower_name == "sprintf" => {
                            sprintf_values_before_url_query(format.as_str())
                        }
                        _ => None,
                    };
                    let value_index = |e: &Expr| {
                        fc.args
                            .iter()
                            .skip(1)
                            .position(|a| a.value().is_some_and(|v| std::ptr::eq(v, e)))
                    };
                    let taint = text.into_iter().fold(Taint::NONE, |acc, e| {
                        let taint = expr_taint(e, ctx, db, file);
                        match (before_query, value_index(e)) {
                            (Some(before), Some(index)) if index >= before => {
                                acc | taint.without(Taint::SSRF)
                            }
                            _ => acc | taint,
                        }
                    });
                    return if starts_with_fixed_url_origin(expr, ctx, db, file) {
                        taint.without(Taint::SSRF | Taint::FILE)
                    } else {
                        taint
                    };
                }
                // `JSON_HEX_TAG` also encodes `<` and `>`, so the JSON can't open a tag.
                if lower_name == "json_encode"
                    || crate::frameworks::wordpress::encodes_json(db, &lower_name)
                {
                    let taint = args_taint(&fc.args[..fc.args.len().min(1)], ctx, db, file)
                        | builtin_key_names_taint(&lower_name, &fc.args, ctx);
                    let hex_tag = fc
                        .args
                        .get(1)
                        .and_then(|a| a.value())
                        .is_some_and(|flags| has_flag(flags, "JSON_HEX_TAG"));
                    // JSON escapes every control character, line breaks included.
                    let taint = taint.without(Taint::HEADER);
                    return if hex_tag {
                        taint.without(Taint::HTML)
                    } else {
                        taint
                    };
                }
                // The keys of an array whose key names are known exactly don't carry its values' taint.
                if matches!(
                    lower_name.as_str(),
                    "array_keys" | "array_key_first" | "array_key_last" | "key"
                ) {
                    if let Some(keys) = fc
                        .args
                        .first()
                        .and_then(|a| a.value())
                        .and_then(|array| exact_key_names(array, ctx, db, file))
                    {
                        return keys;
                    }
                    // Names of the process's own variables can't choose a value for one.
                    if fc.args.first().and_then(|a| a.value()).is_some_and(|array| {
                        matches!(&unwrap_parens(array).kind,
                            ExprKind::Variable(v) if matches!(v.trim_start_matches('$'), "_SERVER" | "_ENV"))
                    }) {
                        return Taint::ALL.without(Taint::ENV);
                    }
                }
                if let Some(taint) = callback_builtin_taint(&lower_name, &fc.args, ctx, db, file) {
                    return taint;
                }
                // `compact('id')` copies `$id`'s current value into the
                // returned array; only literal names are resolved, matching
                // `compact_return_type`.
                if lower_name == "compact" {
                    return fc
                        .args
                        .iter()
                        .filter_map(|a| a.value())
                        .fold(Taint::NONE, |acc, v| match &v.kind {
                            ExprKind::String(var_name) => acc | ctx.var_taint(var_name.as_str()),
                            _ => acc,
                        });
                }
                let found = name.find(db, file);
                let resolved = found
                    .as_ref()
                    .map_or(name.global.unwrap_or(&name.qualified), |(n, _)| n);
                let func = found.as_ref().map(|(_, f)| f);
                if let Some(f) = func.as_ref().filter(|f| f.is_taint_source) {
                    return source_kinds(f.taint.as_deref());
                }
                if let Some(f) = func.as_ref().filter(|f| is_user_code(f.location.as_ref())) {
                    return user_call_taint(
                        &f.params,
                        &fc.args,
                        f.return_type.as_deref(),
                        f.taint.as_deref(),
                        CalleeBody::of(f.location.as_ref(), file),
                        None,
                        || {
                            crate::db::taint_sources::function_returns_param(
                                db,
                                file,
                                f.fqn.as_ref(),
                            )
                        },
                        || false,
                        || {
                            crate::db::taint_sources::function_reads_source(
                                db,
                                file,
                                f.fqn.as_ref(),
                            )
                        },
                        || crate::db::function_taint_summary(db, file, f.fqn.as_ref()),
                        ctx,
                        db,
                        file,
                    );
                }
                // A builtin's result is derived from its arguments unless it can
                // only return values that carry no payload (`strlen`, `is_numeric`).
                if !resolved.contains('\\')
                    && crate::stubs::is_builtin_function(&crate::util::php_ident_lowercase(
                        resolved,
                    ))
                {
                    let safe_return = func
                        .as_ref()
                        .and_then(|f| f.return_type.as_deref())
                        .is_some_and(|ty| ty.is_void() || is_injection_safe_type(ty));
                    // A path sink returns file data, not the path; a tainted path
                    // is reported at the call itself.
                    let reads_path = classify_sink(&lower_name) == Some(SinkKind::File);
                    if !safe_return && !reads_path {
                        return builtin_args_taint(&lower_name, &fc.args, ctx, db, file)
                            | builtin_key_names_taint(&lower_name, &fc.args, ctx);
                    }
                }
            }
            Taint::NONE
        }

        ExprKind::New(new) if opens_raw_request_body(new, ctx, db, file) => Taint::ALL,
        ExprKind::New(new) => iterator_wrapper_taint(new, ctx, db, file),

        ExprKind::StaticPropertyAccess(spa) => crate::expr::assignment::resolve_static_prop_target(
            spa, ctx, db, file,
        )
        .map_or(Taint::NONE, |(fqcn, prop_name)| {
            let key = crate::db::taint_sources::prop_key(&prop_name, true);
            // What this body last wrote there wins over what other functions write.
            let elsewhere = if ctx.skips_global_writers
                || ctx.static_prop_written(&fqcn, &prop_name)
            {
                Taint::NONE
            } else {
                let global = crate::db::taint_sources::global_write_key(Some(&fqcn), key.as_str());
                crate::db::taint_sources::global_write_taint(db, file, global)
            };
            ctx.static_prop_taint(&fqcn, &prop_name)
                | class_property_taint(db, file, &fqcn, key)
                | elsewhere
        }),

        ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) => {
            if let Some(taint) = block_render_taint(mc, ctx, db, file) {
                return taint;
            }
            if let Some((closure, args)) = closure_method_call(mc, ctx) {
                return closure_call_taint(&closure, args, ctx, db, file);
            }
            if let Some(key) = server_bag_read_key(&mc.object, &mc.method, &mc.args) {
                if is_server_bag_receiver(&mc.object, ctx, db, file) {
                    return server_bag_read_taint(key, &mc.args, ctx, db, file);
                }
            }
            if let Some(key) = attributes_bag_read_key(&mc.object, &mc.method, &mc.args) {
                if is_request_bag_receiver(&mc.object, SYMFONY_REQUEST, ctx, db, file) {
                    return if is_route_parameter_key(key) {
                        ROUTE_PARAM_TAINT
                    } else {
                        Taint::NONE
                    };
                }
            }
            if let Some(keys) = validated_call_keys(&mc.object, &mc.method, &mc.args, ctx, db, file)
            {
                return keys.keys.iter().fold(keys.rest, |acc, (_, t)| acc | *t);
            }
            // A tainted object's methods return its data (`$request->query->get('q')`).
            let receiver = expr_taint(&mc.object, ctx, db, file);
            let ExprKind::Identifier(method_name) = &mc.method.kind else {
                return receiver;
            };
            let method_lower = crate::util::php_ident_lowercase(method_name.as_ref());
            if db.stored_taint()
                && is_eloquent_retrieval(&method_lower)
                && crate::frameworks::laravel::is_model_builder_chain(&mc.object, ctx, db, file)
            {
                return Taint::ALL;
            }
            let Some(recv_ty) = chained_object_type(&mc.object, ctx, db, file) else {
                let produced = produced_object_classes(&mc.object, db, file);
                let removed = produced
                    .iter()
                    .map(|class| sanitized_method_kinds(db, class, &method_lower))
                    .reduce(|a, b| Some(a?.intersection(b?)))
                    .flatten();
                if let Some(removed) = removed {
                    return args_taint(&mc.args, ctx, db, file).without(removed);
                }
                if !produced.is_empty()
                    && produced
                        .iter()
                        .all(|class| result_ignores_receiver(db, class, &method_lower))
                {
                    return args_taint(&mc.args, ctx, db, file);
                }
                // The method's own body decides what an object built in place returns.
                return produced
                    .iter()
                    .filter(|class| !class.is_empty())
                    .filter_map(|class| {
                        method_call_taint(
                            crate::db::Fqcn::from_str(db, class),
                            &method_lower,
                            &mc.args,
                            Some(&mc.object),
                            false,
                            ctx,
                            db,
                            file,
                        )
                    })
                    .fold(receiver, |acc, taint| acc | taint);
            };
            let mut taint = Taint::NONE;
            let mut receiver_flows = true;
            let (mut ignoring_receiver, mut objects) = (0, 0);
            // Its summary returns the properties a scalar result is built from.
            let param_receiver = is_fluent_param_receiver(&mc.object, ctx, db, file);
            for atom in &recv_ty.types {
                // A fluent `with*()` call returns `static`, the receiver's own class.
                let fqcn = match atom {
                    mir_types::Atomic::TNamedObject { fqcn, .. }
                    | mir_types::Atomic::TStaticObject { fqcn }
                    | mir_types::Atomic::TSelf { fqcn } => fqcn,
                    _ => continue,
                };
                objects += 1;
                // Laravel's `route()` without a key returns the `Route` object.
                let route_object = method_lower == "route" && mc.args.is_empty();
                if let Some(taint) =
                    framework_state_read_taint(db, fqcn.as_ref(), &method_lower, &mc.args)
                {
                    return taint;
                }
                if is_psr7_route_attribute_read(db, fqcn.as_ref(), &method_lower, &mc.args) {
                    return ROUTE_PARAM_TAINT;
                }
                if is_cli_input_method(db, fqcn.as_ref(), &method_lower) {
                    return CLI_INPUT_TAINT;
                }
                if is_stored_data_method(db, fqcn.as_ref(), &method_lower) {
                    return Taint::ALL;
                }
                if method_lower == "getmessage" && is_throwable(db, fqcn.as_ref()) {
                    if let ExprKind::Variable(var) = &unwrap_parens(&mc.object).kind {
                        taint |= ctx.prop_taint(var.trim_start_matches('$'), THROWABLE_MESSAGE);
                    }
                }
                if !route_object
                    && is_framework_request_source(db, fqcn.as_ref(), &method_lower)
                    && !absorbed_by_supertype(db, fqcn.as_ref(), &recv_ty)
                {
                    // Validation checks `input()`, where the body wins over the query string;
                    // `query()` and Symfony's `get()` read the query string first.
                    let validated = if (is_laravel_request(db, fqcn.as_ref())
                        && matches!(
                            method_lower.as_str(),
                            "input" | "post" | "string" | "str" | "json" | "validated"
                        ))
                        || (method_lower == "get_param"
                            && crate::frameworks::wordpress::is_rest_request(db, fqcn.as_ref()))
                    {
                        validated_input_safe_kinds(ctx, mc.args.first().and_then(|a| a.value()))
                    } else {
                        Taint::NONE
                    };
                    return Taint::ALL
                        .without(request_source_safe_kinds(&method_lower))
                        .without(validated);
                }
                if let Some(removed) = sanitized_method_kinds(db, fqcn.as_ref(), &method_lower) {
                    return args_taint(&mc.args, ctx, db, file).without(removed);
                }
                if result_ignores_receiver(db, fqcn.as_ref(), &method_lower) {
                    ignoring_receiver += 1;
                    taint |= args_taint(&mc.args, ctx, db, file);
                    continue;
                }
                // `withHost($h)` and `resolve($ref)` build a URL from their arguments.
                if is_uri_class(fqcn.as_ref())
                    && (method_lower.starts_with("with") || method_lower == "resolve")
                {
                    taint |= args_taint(&mc.args, ctx, db, file);
                }
                let here = crate::db::Fqcn::from_str(db, fqcn.as_ref());
                match crate::db::find_method_respecting_precedence(db, here, &method_lower) {
                    Some((owner, m)) => {
                        let declared = m.return_type.as_deref();
                        let summarized_scalar = param_receiver
                            && !m.is_abstract
                            && CalleeBody::of(m.location.as_ref(), file) == CalleeBody::Summarized
                            && match declared {
                                Some(ty) => !ty.types.is_empty() && !type_may_hold_object(ty),
                                None => !crate::db::taint_sources::method_returns_object(
                                    db,
                                    file,
                                    owner.as_ref(),
                                    &method_lower,
                                ),
                            };
                        receiver_flows &= !summarized_scalar
                            && !declared
                                .is_some_and(|ty| ty.is_void() || is_injection_safe_type(ty));
                    }
                    None => {
                        taint |=
                            magic_member_taint(fqcn, "__call", Some(&mc.object), ctx, db, file);
                    }
                }
                if let Some(t) = method_call_taint(
                    here,
                    &method_lower,
                    &mc.args,
                    Some(&mc.object),
                    false,
                    ctx,
                    db,
                    file,
                ) {
                    taint |= t;
                }
            }
            if receiver_flows && ignoring_receiver < objects {
                taint |= receiver;
            }
            taint
        }

        ExprKind::StaticMethodCall(smc) => {
            let fqcn_opt: Option<std::sync::Arc<str>> = if let Some(resolved) =
                smc.class.kind.resolve_name_ref(db, file)
            {
                match resolved.as_str() {
                    "self" | "static" => ctx.self_fqcn.clone().or_else(|| ctx.static_fqcn.clone()),
                    "parent" => ctx.parent_fqcn.clone(),
                    s => Some(std::sync::Arc::from(s)),
                }
            } else {
                // `$class::method()` / `$this::method()`.
                crate::expr::assignment::resolve_chained_receiver_type(&smc.class, ctx, db, file)
                    .and_then(|ty| {
                        ty.types.iter().find_map(|atom| match atom {
                            mir_types::Atomic::TClassString(Some(fqcn))
                            | mir_types::Atomic::TNamedObject { fqcn, .. }
                            | mir_types::Atomic::TSelf { fqcn }
                            | mir_types::Atomic::TStaticObject { fqcn }
                            | mir_types::Atomic::TParent { fqcn } => {
                                Some(std::sync::Arc::from(fqcn.as_ref()))
                            }
                            _ => None,
                        })
                    })
            };
            if let (Some(fqcn), ExprKind::Identifier(method_name)) = (fqcn_opt, &smc.method.kind) {
                let method_lower = crate::util::php_ident_lowercase(method_name.as_ref());
                if is_stored_data_static_call(db, fqcn.as_ref(), &method_lower) {
                    return Taint::ALL;
                }
                if is_laravel_request_facade_source(fqcn.as_ref(), &method_lower) {
                    return Taint::ALL;
                }
                if method_lower == "parse" && is_uri_class(fqcn.as_ref()) {
                    return args_taint(&smc.args, ctx, db, file);
                }
                if let Some(removed) = sanitized_static_kinds(fqcn.as_ref(), &method_lower) {
                    return smc
                        .args
                        .first()
                        .and_then(|arg| arg.value())
                        .map_or(Taint::NONE, |value| expr_taint(value, ctx, db, file))
                        .without(removed);
                }
                let here = crate::db::Fqcn::from_str(db, fqcn.as_ref());
                let forwards_this = match &smc.class.kind {
                    ExprKind::Variable(v) => &**v == "this",
                    kind => kind.name_bare().is_some_and(|id| {
                        ["self", "static", "parent"]
                            .iter()
                            .any(|k| id.eq_ignore_ascii_case(k))
                    }),
                };
                let this_receiver = forwards_this.then(|| Expr {
                    kind: ExprKind::Variable("this".into()),
                    span: smc.class.span,
                });
                if let Some(taint) = method_call_taint(
                    here,
                    &method_lower,
                    &smc.args,
                    this_receiver.as_ref(),
                    false,
                    ctx,
                    db,
                    file,
                ) {
                    return taint;
                }
                if crate::db::find_method_respecting_precedence(db, here, &method_lower).is_none() {
                    return magic_member_taint(&fqcn, "__callstatic", None, ctx, db, file);
                }
            }
            Taint::NONE
        }

        _ => Taint::NONE,
    }
}

/// What a magic method of the program's own returns for a member its class doesn't declare:
/// `__get` for a property, `__call` or `__callStatic` for a method, `offsetGet` for an element.
fn magic_member_taint(
    class: &str,
    magic: &str,
    receiver: Option<&Expr>,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    let here = crate::db::Fqcn::from_str(db, class);
    method_call_taint(here, magic, &[], receiver, false, ctx, db, file).unwrap_or_default()
}

/// What `foreach` yields from an object of the program's own `Iterator` (its `current()`) or
/// `IteratorAggregate` (what its `getIterator()` returns).
pub fn iterator_value_taint(
    iterable: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    if !db.taint_analysis() {
        return Taint::NONE;
    }
    let mut taint = Taint::NONE;
    let classes: Vec<std::sync::Arc<str>> = match &unwrap_parens(iterable).kind {
        ExprKind::New(_) => produced_object_classes(iterable, db, file)
            .into_iter()
            .map(std::sync::Arc::from)
            .collect(),
        ExprKind::Variable(name) if &**name != "this" => ctx
            .get_var(name.trim_start_matches('$'))
            .types
            .iter()
            .filter_map(|atom| match atom {
                mir_types::Atomic::TNamedObject { fqcn, .. } => {
                    Some(std::sync::Arc::from(fqcn.as_ref()))
                }
                _ => None,
            })
            .collect(),
        _ => return Taint::NONE,
    };
    for fqcn in classes {
        let here = crate::db::Fqcn::from_str(db, &fqcn);
        for (interface, method) in [
            ("Iterator", "current"),
            ("IteratorAggregate", "getiterator"),
        ] {
            if !crate::db::extends_or_implements(db, &fqcn, interface) {
                continue;
            }
            let declared = crate::db::find_method_respecting_precedence(db, here, method);
            if declared.is_some_and(|(_, m)| is_user_code(m.location.as_ref())) {
                taint |= magic_member_taint(&fqcn, method, Some(iterable), ctx, db, file);
            }
        }
    }
    taint
}

/// A value with the properties of an object it may be: what `(array) $object` and
/// `get_object_vars($object)` hold.
fn object_contents_taint(
    value: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    object_prop_taints(value, ctx, db, file)
        .into_iter()
        .fold(expr_taint(value, ctx, db, file), |acc, (_, taint)| {
            acc | taint
        })
}

/// What `$obj[$key]` reads through the `offsetGet()` of a class of the program's own.
fn offset_get_taint(
    array: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<Taint> {
    let ExprKind::Variable(name) = &array.kind else {
        return None;
    };
    let ty = ctx.get_var(name);
    let mut found = false;
    let mut taint = Taint::NONE;
    for atom in &ty.types {
        if let mir_types::Atomic::TNamedObject { fqcn, .. } = atom {
            let here = crate::db::Fqcn::from_str(db, fqcn.as_ref());
            if let Some((_, m)) =
                crate::db::find_method_respecting_precedence(db, here, "offsetget")
            {
                if is_user_code(m.location.as_ref()) {
                    found = true;
                    taint |=
                        magic_member_taint(fqcn.as_ref(), "offsetget", Some(array), ctx, db, file);
                }
            }
        }
    }
    found.then_some(taint)
}

fn is_throwable(db: &dyn crate::db::MirDatabase, fqcn: &str) -> bool {
    fqcn.eq_ignore_ascii_case("Throwable")
        || crate::db::extends_or_implements(db, fqcn, "Throwable")
}

pub(super) fn is_server_bag_receiver(
    object: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> bool {
    let (ExprKind::PropertyAccess(pa) | ExprKind::NullsafePropertyAccess(pa)) =
        &unwrap_parens(object).kind
    else {
        return false;
    };
    crate::expr::assignment::resolve_chained_receiver_type(&pa.object, ctx, db, file).is_some_and(
        |ty| {
            ty.types.iter().all(|atom| {
                matches!(atom, mir_types::Atomic::TNamedObject { fqcn, .. }
                    if is_request_bag_property(db, fqcn.as_ref(), "server"))
            })
        },
    )
}

/// Whether `object` is a property read on an instance of `class`: `$request->attributes`.
pub(super) fn is_request_bag_receiver(
    object: &Expr,
    class: &str,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> bool {
    let (ExprKind::PropertyAccess(pa) | ExprKind::NullsafePropertyAccess(pa)) =
        &unwrap_parens(object).kind
    else {
        return false;
    };
    crate::expr::assignment::resolve_chained_receiver_type(&pa.object, ctx, db, file).is_some_and(
        |ty| {
            ty.types.iter().all(|atom| {
                matches!(atom, mir_types::Atomic::TNamedObject { fqcn, .. }
                    if fqcn.eq_ignore_ascii_case(class)
                        || crate::db::extends_or_implements(db, fqcn, class))
            })
        },
    )
}

/// Classes an object expression may be an instance of.
pub(super) fn receiver_classes(
    object: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Vec<std::sync::Arc<str>> {
    if matches!(&object.kind, ExprKind::Variable(v) if &**v == "this") {
        return ctx.self_fqcn.iter().cloned().collect();
    }
    crate::expr::assignment::resolve_chained_receiver_type(object, ctx, db, file)
        .map(|ty| {
            ty.types
                .iter()
                .filter_map(|atom| match atom {
                    mir_types::Atomic::TNamedObject { fqcn, .. } => {
                        Some(std::sync::Arc::from(fqcn.as_ref()))
                    }
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Whether a declaration at `location` has a body worth summarizing.
pub(super) fn is_user_code(location: Option<&mir_types::Location>) -> bool {
    location.is_some_and(|loc| !crate::stubs::is_stub_path(loc.file.as_ref()))
}

/// `…/vendor/<vendor>/<package>` prefix of a Composer dependency's path.
pub(crate) fn vendor_package(path: &str) -> Option<&str> {
    if !path.contains("vendor") {
        return None;
    }
    let bytes = path.as_bytes();
    let is_sep = |b: u8| b == b'/' || b == b'\\';
    let start = (0..bytes.len().checked_sub(b"vendor/".len())? + 1)
        .rev()
        .find(|&i| {
            bytes[i..].starts_with(b"vendor")
                && is_sep(bytes[i + b"vendor".len()])
                && (i == 0 || is_sep(bytes[i - 1]))
        })?
        + b"vendor".len();
    let mut separators = bytes[start..]
        .iter()
        .enumerate()
        .filter(|(_, b)| is_sep(**b))
        .map(|(i, _)| start + i);
    separators.next()?;
    separators.next()?;
    Some(separators.next().map_or(path, |end| &path[..end]))
}

/// A callee in another Composer package than `from` is treated like a builtin:
/// its arguments pass through, and its body isn't summarized.
pub fn is_dependency_of(callee_path: &str, from: &str) -> bool {
    vendor_package(callee_path).is_some_and(|package| vendor_package(from) != Some(package))
}

/// The declaration whose taint annotations apply to `m`: its own, else the nearest overridden one's.
fn annotated_declaration(
    db: &dyn crate::db::MirDatabase,
    owner: &str,
    method_lower: &str,
    m: &std::sync::Arc<mir_codebase::definitions::MethodDef>,
) -> std::sync::Arc<mir_codebase::definitions::MethodDef> {
    if m.is_taint_source || m.taint.is_some() {
        return m.clone();
    }
    crate::db::class_ancestors_by_fqcn(db, crate::db::Fqcn::from_str(db, owner))
        .iter()
        .skip(1)
        .find_map(|ancestor| {
            crate::db::find_method_in_class(
                db,
                crate::db::Fqcn::from_str(db, ancestor),
                method_lower,
            )
            .filter(|d| d.is_taint_source || d.taint.is_some())
        })
        .unwrap_or_else(|| m.clone())
}

/// Taint of a call to `method_lower` on `class`, or `None` when the method is
/// unknown; `dispatched` when the call names an abstract method `class` implements.
#[allow(clippy::too_many_arguments)]
pub(super) fn method_call_taint(
    class: crate::db::Fqcn<'_>,
    method_lower: &str,
    args: &[php_ast::owned::Arg],
    receiver: Option<&Expr>,
    dispatched: bool,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<Taint> {
    let args = &*forwarded_args(args, ctx);
    let (owner, m) = crate::db::find_method_respecting_precedence(db, class, method_lower)?;
    let annotated = annotated_declaration(db, &owner, method_lower, &m);
    if annotated.is_taint_source {
        return Some(source_kinds(annotated.taint.as_deref()));
    }
    if !is_user_code(m.location.as_ref()) && annotated.taint.is_none() {
        return None;
    }
    if annotated.taint.is_none() {
        let implementations = crate::db::taint_sources::method_implementations(
            db,
            class.name(db).as_str(),
            method_lower,
        );
        if !implementations.is_empty() {
            let taint = implementations
                .iter()
                .fold(Taint::NONE, |acc, implementor| {
                    let here = crate::db::Fqcn::from_str(db, implementor.as_str());
                    acc | method_call_taint(here, method_lower, args, receiver, true, ctx, db, file)
                        .unwrap_or_default()
                });
            return (!taint.is_empty()).then_some(taint);
        }
    }
    let body = match CalleeBody::of(m.location.as_ref(), file) {
        _ if m.is_abstract || crate::db::is_interface(db, owner.as_ref()) => CalleeBody::None,
        // Like the abstract declaration, an implementation in another package
        // is described by its annotations alone.
        CalleeBody::Dependency if dispatched => CalleeBody::None,
        body => body,
    };
    let taint = user_call_taint(
        &m.params,
        args,
        m.return_type.as_deref(),
        annotated.taint.as_deref(),
        body,
        receiver,
        || crate::db::taint_sources::method_returns_param(db, file, owner.as_ref(), method_lower),
        || crate::db::taint_sources::method_returns_prop(db, file, owner.as_ref(), method_lower),
        || crate::db::taint_sources::method_reads_source(db, file, owner.as_ref(), method_lower),
        || crate::db::method_taint_summary(db, file, owner.as_ref(), method_lower),
        ctx,
        db,
        file,
    );
    (!taint.is_empty()).then_some(taint)
}
/// Positions (among the values after the format) a printf-style format
/// interpolates as text; numeric conversions (`%d`, `%.2f`, `%x`) can't carry
/// a payload. `None` when the format is malformed.
pub(super) fn format_text_positions(format: &str) -> Option<Vec<usize>> {
    let mut positions = Vec::new();
    let mut next = 0;
    let mut chars = format.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            continue;
        }
        if chars.peek() == Some(&'%') {
            chars.next();
            continue;
        }
        let mut digits = String::new();
        while let Some(d) = chars.peek().copied().filter(char::is_ascii_digit) {
            digits.push(d);
            chars.next();
        }
        let position = if chars.peek() == Some(&'$') && !digits.is_empty() {
            chars.next();
            digits.parse::<usize>().ok()?.checked_sub(1)?
        } else {
            let position = next;
            next += 1;
            position
        };
        loop {
            match chars.next()? {
                '-' | '+' | ' ' | '0'..='9' | '.' => {}
                '\'' => {
                    chars.next()?;
                }
                's' | 'c' => {
                    positions.push(position);
                    break;
                }
                'b' | 'd' | 'e' | 'E' | 'f' | 'F' | 'g' | 'G' | 'h' | 'H' | 'o' | 'u' | 'x'
                | 'X' => break,
                _ => return None,
            }
        }
    }
    Some(positions)
}

/// Positions of the values a literal `sscanf` format reads as text; numeric conversions (`%d`,
/// `%x`, `%f`) can't carry a payload. `None` when the format isn't a literal or is malformed.
pub fn sscanf_text_positions(args: &[php_ast::owned::Arg]) -> Option<Vec<usize>> {
    let ExprKind::String(format) = &args.get(1)?.value()?.kind else {
        return None;
    };
    let mut positions = Vec::new();
    let mut next = 0;
    let mut chars = format.as_str().chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            continue;
        }
        if chars.next_if_eq(&'%').is_some() {
            continue;
        }
        let assigned = chars.next_if_eq(&'*').is_none();
        let mut digits = String::new();
        while let Some(d) = chars.next_if(char::is_ascii_digit) {
            digits.push(d);
        }
        let position = if chars.next_if_eq(&'$').is_some() {
            digits.parse::<usize>().ok()?.checked_sub(1)?
        } else {
            while chars.next_if(char::is_ascii_digit).is_some() {}
            next
        };
        while chars.next_if(|c| matches!(c, 'h' | 'l' | 'L')).is_some() {}
        let text = match chars.next()? {
            's' | 'c' => true,
            '[' => {
                chars.next_if_eq(&'^');
                // A `]` right after the opening bracket is a member of the set.
                chars.next_if_eq(&']');
                while chars.next()? != ']' {}
                true
            }
            'd' | 'i' | 'u' | 'x' | 'X' | 'o' | 'f' | 'e' | 'E' | 'g' | 'n' => false,
            _ => return None,
        };
        if assigned {
            if text {
                positions.push(position);
            }
            next = position + 1;
        }
    }
    Some(positions)
}

/// The arguments of a printf-family call whose text ends up in the result:
/// the format itself and the values it interpolates with `%s`. `None` when the
/// call isn't printf-style.
pub fn format_text_args<'e>(
    fn_name_lower: &str,
    args: &'e [php_ast::owned::Arg],
) -> Option<Vec<&'e Expr>> {
    let (format_index, values_as_array) = match fn_name_lower {
        "sprintf" | "printf" => (0, false),
        "fprintf" => (1, false),
        "vsprintf" | "vprintf" => (0, true),
        "vfprintf" => (1, true),
        _ => return None,
    };
    if args.iter().any(|a| a.name.is_some() || a.unpack()) {
        return None;
    }
    let format = args.get(format_index)?.value()?;
    let values = || args.iter().skip(format_index + 1).filter_map(|a| a.value());
    let ExprKind::String(literal) = &format.kind else {
        return Some(std::iter::once(format).chain(values()).collect());
    };
    let Some(positions) = format_text_positions(literal.as_str()) else {
        return Some(std::iter::once(format).chain(values()).collect());
    };
    if values_as_array {
        return Some(if positions.is_empty() {
            Vec::new()
        } else {
            values().collect()
        });
    }
    Some(
        values()
            .enumerate()
            .filter(|(i, _)| positions.contains(i))
            .map(|(_, v)| v)
            .collect(),
    )
}

/// Classes of a receiver chain that starts at a function call or a `new`.
pub(super) fn chained_receiver_classes(
    object: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Vec<std::sync::Arc<str>> {
    chained_object_type(object, ctx, db, file)
        .map(|ty| {
            ty.types
                .iter()
                .filter_map(|atom| match atom {
                    mir_types::Atomic::TNamedObject { fqcn, .. }
                    | mir_types::Atomic::TStaticObject { fqcn }
                    | mir_types::Atomic::TSelf { fqcn } => {
                        Some(std::sync::Arc::from(fqcn.as_ref()))
                    }
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Declared type of a receiver, also when the chain starts at a function call or a `new`.
pub(super) fn chained_object_type(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<mir_types::Type> {
    crate::expr::assignment::resolve_chained_receiver_type(expr, ctx, db, file)
        .or_else(|| crate::recursion::ensure_stack(|| built_object_type(expr, db, file)))
}

/// Declared type of a chain rooted at a function call or a `new`, which the receiver resolver
/// gives up on at every hop.
fn built_object_type(
    expr: &Expr,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<mir_types::Type> {
    match &unwrap_parens(expr).kind {
        ExprKind::FunctionCall(_) => function_call_object_type(expr, db, file),
        ExprKind::New(_) => {
            let classes = produced_object_classes(expr, db, file);
            let [class] = classes.as_slice() else {
                return None;
            };
            Some(mir_types::Type::single(mir_types::Atomic::TNamedObject {
                fqcn: mir_types::Name::from(class.as_str()),
                type_params: Default::default(),
            }))
        }
        ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) => {
            let base = crate::recursion::ensure_stack(|| built_object_type(&mc.object, db, file))?;
            let ExprKind::Identifier(name) = &mc.method.kind else {
                return None;
            };
            let lower = crate::util::php_ident_lowercase(name);
            let mut result = mir_types::Type::empty();
            for atom in &base.types {
                let (mir_types::Atomic::TNamedObject { fqcn, .. }
                | mir_types::Atomic::TStaticObject { fqcn }
                | mir_types::Atomic::TSelf { fqcn }) = atom
                else {
                    continue;
                };
                let found = crate::db::find_method_respecting_precedence(
                    db,
                    crate::db::Fqcn::from_str(db, fqcn.as_ref()),
                    &lower,
                );
                if let Some(ty) = found.and_then(|(_, m)| m.return_type.as_deref().cloned()) {
                    result.merge_with(&ty);
                }
            }
            (!result.types.is_empty()).then_some(result)
        }
        _ => None,
    }
}

/// Declared return type of a call to a non-source function when it may be an object;
/// `request()->input()` resolves the conditional return through omitted arguments' defaults.
fn function_call_object_type(
    expr: &Expr,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<mir_types::Type> {
    let ExprKind::FunctionCall(fc) = &unwrap_parens(expr).kind else {
        return None;
    };
    let (_, func) = fc.name.kind.function_ref(db, file)?.find(db, file)?;
    if func.is_taint_source {
        return None;
    }
    let declared = func.return_type.as_deref()?.clone();
    let arg_types = vec![mir_types::Type::mixed(); fc.args.len()];
    let ty = crate::call::resolve_conditional_return(declared, db, None, |name| {
        crate::call::conditional_param_type(db, None, &func.params, &fc.args, &arg_types, name)
    });
    ty.types
        .iter()
        .any(|atom| matches!(atom, mir_types::Atomic::TNamedObject { .. }))
        .then_some(ty)
}

/// Classes of the object a `new` or function call yields, when that is declared.
pub(super) fn produced_object_classes(
    expr: &Expr,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Vec<String> {
    match &unwrap_parens(expr).kind {
        ExprKind::New(n) => match n.class.kind.resolve_name_ref(db, file) {
            Some(resolved) => {
                if matches!(resolved.as_str(), "self" | "static" | "parent") {
                    Vec::new()
                } else {
                    vec![resolved]
                }
            }
            _ => Vec::new(),
        },
        ExprKind::FunctionCall(fc) => {
            let Some(name) = fc.name.kind.function_ref(db, file) else {
                return Vec::new();
            };
            let Some(ty) = name
                .find(db, file)
                .map(|(_, f)| f)
                .filter(|f| !f.is_taint_source)
                .and_then(|f| f.return_type.as_deref().cloned())
            else {
                return Vec::new();
            };
            ty.types
                .iter()
                .filter_map(|atom| match atom {
                    mir_types::Atomic::TNamedObject { fqcn, .. } => Some(fqcn.to_string()),
                    mir_types::Atomic::TFalse | mir_types::Atomic::TNull => None,
                    _ => Some(String::new()),
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

/// Whether a binary operator's result is a number or a bool, never a copy of an operand's text.
fn yields_number_or_bool(
    op: php_ast::ast::BinaryOp,
    left: &Expr,
    right: &Expr,
    ctx: &FlowState,
) -> bool {
    use php_ast::ast::BinaryOp::*;
    match op {
        Sub | Mul | Div | Mod | Pow | ShiftLeft | ShiftRight | Spaceship | Equal | NotEqual
        | Identical | NotIdentical | Less | Greater | LessOrEqual | GreaterOrEqual | BooleanAnd
        | BooleanOr | LogicalAnd | LogicalOr | LogicalXor | Instanceof => true,
        // `+` unions arrays and the bitwise operators combine strings byte by byte; a scalar operand rules both out.
        Add | BitwiseAnd | BitwiseOr | BitwiseXor => {
            is_known_scalar(left, ctx) || is_known_scalar(right, ctx)
        }
        _ => false,
    }
}

fn is_known_scalar(expr: &Expr, ctx: &FlowState) -> bool {
    match &expr.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Null => true,
        ExprKind::Parenthesized(inner) => is_known_scalar(inner, ctx),
        ExprKind::UnaryPrefix(u) => matches!(
            u.op,
            php_ast::ast::UnaryPrefixOp::Negate
                | php_ast::ast::UnaryPrefixOp::Plus
                | php_ast::ast::UnaryPrefixOp::BooleanNot
        ),
        ExprKind::Cast(kind, _) => matches!(
            kind,
            php_ast::ast::CastKind::Int
                | php_ast::ast::CastKind::Float
                | php_ast::ast::CastKind::Bool
        ),
        ExprKind::Variable(name) => {
            is_injection_safe_type(&ctx.get_var(name.trim_start_matches('$')))
        }
        _ => false,
    }
}

/// Taint of a ternary branch, seeing the validation guards its condition proves.
fn branch_taint(
    condition: &Expr,
    holds: bool,
    branch: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    if !has_taint_guard(condition, crate::taint_guard::GuardScope { ctx, db, file }) {
        return expr_taint(branch, ctx, db, file);
    }
    let mut branch_ctx = ctx.clone();
    crate::narrowing::narrow_from_condition(condition, &mut branch_ctx, holds, db, file);
    expr_taint(branch, &branch_ctx, db, file)
}

fn has_taint_guard(condition: &Expr, scope: crate::taint_guard::GuardScope<'_>) -> bool {
    if crate::taint_guard::guarded_when(condition, true, scope).is_some()
        || crate::taint_guard::guarded_when(condition, false, scope).is_some()
    {
        return true;
    }
    match &condition.kind {
        ExprKind::Parenthesized(inner) => has_taint_guard(inner, scope),
        ExprKind::UnaryPrefix(u) if u.op == php_ast::ast::UnaryPrefixOp::BooleanNot => {
            has_taint_guard(&u.operand, scope)
        }
        ExprKind::Binary(b) => has_taint_guard(&b.left, scope) || has_taint_guard(&b.right, scope),
        _ => false,
    }
}

/// `[$object, 'method']`: an object, not a class name, and a literal method name.
fn is_object_method_callable(elements: &[php_ast::owned::ArrayElement], ctx: &FlowState) -> bool {
    let [object, method] = elements else {
        return false;
    };
    if object.key.is_some() || method.key.is_some() || object.is_spread() || method.is_spread() {
        return false;
    }
    let is_object = match &unwrap_parens(object.value()).kind {
        ExprKind::Variable(name) if name.trim_start_matches('$') == "this" => true,
        ExprKind::Variable(name) => {
            let ty = ctx.get_var(name);
            !ty.types.is_empty()
                && ty
                    .types
                    .iter()
                    .all(|a| matches!(a, mir_types::Atomic::TNamedObject { .. }))
        }
        _ => false,
    };
    is_object && matches!(unwrap_parens(method.value()).kind, ExprKind::String(_))
}

/// A cryptographic hash of any input: its raw bytes can be brute-forced to hold a few chosen
/// characters, but its whole encoded text can't be steered into a quote, a path or a name.
fn is_cryptographic_digest(expr: &Expr, db: &dyn crate::db::MirDatabase, file: &str) -> bool {
    let ExprKind::FunctionCall(fc) = &unwrap_parens(expr).kind else {
        return false;
    };
    let Some(name) = fc.name.kind.function_ref(db, file).and_then(|n| {
        n.global_name(db, file)
            .map(crate::util::php_ident_lowercase)
    }) else {
        return false;
    };
    match name.as_str() {
        "md5" | "sha1" => true,
        "hash" | "hash_hmac" => {
            match crate::taint_guard::positional_arg(&fc.args, 0).map(|a| &a.kind) {
                Some(ExprKind::String(algo)) => {
                    let algo = algo.as_str().to_ascii_lowercase();
                    ["sha", "md5", "ripemd", "whirlpool"]
                        .iter()
                        .any(|prefix| algo.starts_with(prefix))
                }
                _ => false,
            }
        }
        _ => false,
    }
}

/// `… Q . str_replace(Q, R, $name) . Q …` with `Q` a backtick or double quote and `R` ending
/// in it: every quote in the name is escaped, so it can't close the quoted SQL identifier.
/// Returns the operands before the name and the escaping call.
fn quoted_identifier<'e>(
    op: &'e php_ast::owned::BinaryExpr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<(&'e Expr, &'e Expr)> {
    let ExprKind::Binary(inner) = &unwrap_parens(&op.left).kind else {
        return None;
    };
    let call = unwrap_parens(&inner.right);
    let ExprKind::FunctionCall(fc) = &call.kind else {
        return None;
    };
    if inner.op != php_ast::ast::BinaryOp::Concat || fc.args.len() != 3 {
        return None;
    }
    let is_str_replace = fc.name.kind.function_ref(db, file).is_some_and(|name| {
        name.global_name(db, file)
            .is_some_and(|n| n.eq_ignore_ascii_case("str_replace"))
    });
    let quote = identifier_quote(concat_edge(&inner.left, false), ctx, QuoteAt::End)?;
    let search = crate::taint_guard::positional_arg(&fc.args, 0)?;
    let replace = unwrap_parens(crate::taint_guard::positional_arg(&fc.args, 1)?);
    let escapes_quote = match (&quote, &replace.kind) {
        (Quote::Char(q), ExprKind::String(r)) => r.as_str().len() > 1 && r.as_str().ends_with(*q),
        (_, ExprKind::Binary(r)) => {
            r.op == php_ast::ast::BinaryOp::Concat
                && quote.is_whole(&r.right, ctx)
                && is_literal_string(&r.left, ctx)
        }
        _ => false,
    };
    let closes = identifier_quote(concat_edge(&op.right, true), ctx, QuoteAt::Start)
        .is_some_and(|closing| closing == quote);
    (is_str_replace && quote.is_whole(search, ctx) && escapes_quote && closes)
        .then_some((&inner.left, call))
}

/// The first (`leftmost`) or last operand of a chain of concatenations.
fn concat_edge(expr: &Expr, leftmost: bool) -> &Expr {
    match &unwrap_parens(expr).kind {
        ExprKind::Binary(b) if b.op == php_ast::ast::BinaryOp::Concat => {
            concat_edge(if leftmost { &b.left } else { &b.right }, leftmost)
        }
        _ => unwrap_parens(expr),
    }
}

#[derive(PartialEq)]
enum Quote<'e> {
    Char(char),
    Variable(&'e str),
}

enum QuoteAt {
    Start,
    End,
}

impl Quote<'_> {
    /// `expr` is this quote and nothing else.
    fn is_whole(&self, expr: &Expr, ctx: &FlowState) -> bool {
        match (self, &unwrap_parens(expr).kind) {
            (Quote::Char(q), ExprKind::String(s)) => s.as_str().chars().eq([*q]),
            (Quote::Variable(v), ExprKind::Variable(name)) => {
                *v == &**name && identifier_quote(expr, ctx, QuoteAt::End).is_some()
            }
            _ => false,
        }
    }
}

/// The backtick or double quote a literal starts or ends with, or a variable that can only hold one.
fn identifier_quote<'e>(expr: &'e Expr, ctx: &FlowState, at: QuoteAt) -> Option<Quote<'e>> {
    let is_quote = |c: char| c == '`' || c == '"';
    match &unwrap_parens(expr).kind {
        ExprKind::String(s) => {
            let c = match at {
                QuoteAt::Start => s.as_str().chars().next(),
                QuoteAt::End => s.as_str().chars().next_back(),
            }?;
            is_quote(c).then_some(Quote::Char(c))
        }
        ExprKind::Variable(name) => {
            let ty = ctx.get_var(name);
            (!ty.types.is_empty()
                && ty.types.iter().all(|a| {
                    matches!(a, mir_types::Atomic::TLiteralString(s)
                        if s.chars().eq(['`']) || s.chars().eq(['"']))
                }))
            .then_some(Quote::Variable(name))
        }
        _ => None,
    }
}

fn is_literal_string(expr: &Expr, ctx: &FlowState) -> bool {
    match &unwrap_parens(expr).kind {
        ExprKind::String(_) => true,
        ExprKind::Variable(name) => {
            let ty = ctx.get_var(name);
            !ty.types.is_empty()
                && ty
                    .types
                    .iter()
                    .all(|a| matches!(a, mir_types::Atomic::TLiteralString(_)))
        }
        _ => false,
    }
}

/// The literal text a concatenation or interpolated string starts with (`prefix`) or ends with.
fn literal_edge(expr: &Expr, prefix: bool) -> Option<&str> {
    use crate::ast_ext::StringPartsExt;
    let mut edge = unwrap_parens(expr);
    while let ExprKind::Binary(b) = &edge.kind {
        if b.op != php_ast::ast::BinaryOp::Concat {
            break;
        }
        edge = unwrap_parens(if prefix { &b.left } else { &b.right });
    }
    match &edge.kind {
        ExprKind::String(s) if !std::ptr::eq(edge, unwrap_parens(expr)) => Some(s.as_str()),
        ExprKind::InterpolatedString(_) | ExprKind::Heredoc(_) => {
            let parts = edge.kind.string_parts();
            match if prefix { parts.first() } else { parts.last() } {
                Some(StringPart::Literal(s)) => Some(s.as_str()),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Whether fixed text at the start (`prefix`) or end of a name keeps it from naming any builtin
/// function or class: `$hook . '_alter'`, but not `'shell_' . $x`.
fn confines_callable_name(text: &str, prefix: bool) -> bool {
    let text = if prefix {
        text.trim_start_matches('\\')
    } else {
        text
    };
    if text.is_empty() || text.contains(':') {
        return false;
    }
    // No function or class name holds such a character.
    if text
        .bytes()
        .any(|b| !(b.is_ascii_alphanumeric() || b == b'_' || b == b'\\' || b >= 0x80))
    {
        return true;
    }
    !crate::stubs::builtin_name_has_affix(text, prefix)
}

#[cfg(test)]
mod tests {
    use super::vendor_package;

    #[test]
    fn vendor_package_prefix() {
        assert_eq!(
            vendor_package("/app/vendor/acme/pkg/src/A.php"),
            Some("/app/vendor/acme/pkg")
        );
        assert_eq!(vendor_package("vendor/acme/pkg"), Some("vendor/acme/pkg"));
        assert_eq!(
            vendor_package(r"C:\app\vendor\acme\pkg\A.php"),
            Some(r"C:\app\vendor\acme\pkg")
        );
        assert_eq!(
            vendor_package("/vendor/a/b/tests/vendor/c/d/E.php"),
            Some("/vendor/a/b/tests/vendor/c/d")
        );
        assert_eq!(vendor_package("/app/vendor/acme"), None);
        assert_eq!(vendor_package("/app/vendor/"), None);
        assert_eq!(vendor_package("/app/vendor"), None);
        assert_eq!(vendor_package("/app/myvendor/acme/pkg/A.php"), None);
        assert_eq!(vendor_package("/app/vendors/acme/pkg/A.php"), None);
        assert_eq!(vendor_package(""), None);
    }
}
