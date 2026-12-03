use super::*;
use crate::ast_ext::ArgExt as _;
use crate::ast_ext::ByteStringExt as _;
use crate::ast_ext::NameResolveExt as _;
use crate::ast_ext::{FunctionRef, FunctionRefExt as _};

/// Whether a call in `expr` takes a `function () {}` literal argument.
pub fn has_closure_argument(expr: &Expr) -> bool {
    let args = match &unwrap_parens(expr).kind {
        ExprKind::FunctionCall(fc) => &fc.args,
        ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) => &mc.args,
        ExprKind::StaticMethodCall(smc) => &smc.args,
        _ => return false,
    };
    args.iter().any(|a| {
        a.value().is_some_and(|v| {
            matches!(unwrap_parens(v).kind, ExprKind::Closure(_)) || has_closure_argument(v)
        })
    })
}

/// The closure a call target evaluates to: a variable bound to one, or a literal.
pub(super) fn callee_closure(
    callee: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<std::sync::Arc<crate::flow_state::ClosureSummary>> {
    let callee = unwrap_parens(callee);
    match &callee.kind {
        ExprKind::Variable(name) => ctx
            .closures
            .by_var
            .get(&mir_types::Name::from(name.trim_start_matches('$')))
            .cloned()
            .or_else(|| invoked_object_summary(name, ctx, db, file)),
        ExprKind::Closure(_) => ctx.closures.by_span.get(&callee.span.start).cloned(),
        ExprKind::New(_) => {
            match &super::propagation::produced_object_classes(callee, db, file)[..] {
                [class] => invoked_class_summary(class, db, file),
                _ => None,
            }
        }
        ExprKind::ArrowFunction(af) => Some(
            ctx.closures
                .by_span
                .get(&callee.span.start)
                .cloned()
                .unwrap_or_else(|| std::sync::Arc::new(arrow_summary(af, ctx, db, file))),
        ),
        ExprKind::ArrayAccess(aa) => {
            let ExprKind::Variable(array) = &unwrap_parens(&aa.array).kind else {
                return None;
            };
            let key = match &unwrap_parens(aa.index.as_ref()?).kind {
                ExprKind::String(s) => s.as_str().to_string(),
                ExprKind::Int(i) => i.to_string(),
                _ => return None,
            };
            ctx.closures
                .by_var
                .get(&crate::flow_state::element_closure_key(array, &key))
                .cloned()
        }
        ExprKind::PropertyAccess(pa) => {
            let ExprKind::Variable(object) = &pa.object.kind else {
                return None;
            };
            let prop = crate::expr::helpers::extract_string_from_expr(&pa.property)?;
            let object = object.trim_start_matches('$');
            ctx.closures
                .by_var
                .get(&crate::flow_state::prop_closure_key(object, &prop))
                .cloned()
                .or_else(|| {
                    (object == "this")
                        .then(|| class_prop_closure(&prop, ctx, db, file))
                        .flatten()
                })
        }
        _ => None,
    }
}

/// The summary of a first-class callable of a named function (`id(...)`), laid out like a closure's.
pub fn callable_summary(
    callable: &Expr,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<std::sync::Arc<crate::flow_state::ClosureSummary>> {
    if !db.taint_analysis() {
        return None;
    }
    let name = callback_function(callable, db, file)?;
    let (resolved, func) = name.find(db, file)?;
    let lower = crate::util::php_ident_lowercase(resolved);
    let tracked = func.params.len().min(MAX_TRACKED_PARAMS);
    let through =
        |kinds: Taint| (0..tracked).fold(Taint::NONE, |acc, slot| acc | Taint::label(slot, kinds));
    let mut summary = TaintSummary::default();
    let is_user_body = CalleeBody::of(func.location.as_ref(), file) == CalleeBody::Summarized;
    if is_user_body {
        if let Some(inferred) = crate::db::function_taint_summary(db, file, func.fqn.as_ref()) {
            summary = inferred;
        }
    } else if !func
        .return_type
        .as_deref()
        .is_some_and(|ty| ty.is_void() || is_injection_safe_type(ty))
    {
        summary.returns = match sanitized_kinds(&lower) {
            Some(removed) => through(Taint::ALL.difference(removed)),
            None => through(Taint::ALL),
        };
    }
    if !is_user_body {
        for sink in builtin_sinks(&lower) {
            let positions = match sink.index {
                Some(index) => index..index + 1,
                None => 0..tracked,
            };
            for param in positions.filter(|param| *param < MAX_TRACKED_PARAMS) {
                summary.param_sinks.push(ParamSink {
                    param,
                    kinds: sink.kind.taint(),
                    issue: sink.kind.issue(),
                    via: None,
                    at: None,
                });
            }
        }
    }
    Some(std::sync::Arc::new(crate::flow_state::ClosureSummary {
        params: func
            .params
            .iter()
            .map(|p| (mir_types::Name::new(p.name.as_ref()), p.is_variadic))
            .collect(),
        summary,
        captures: Vec::new(),
    }))
}

/// The closure an assignment's value evaluates to, when it is one.
pub fn assigned_closure(
    value: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<std::sync::Arc<crate::flow_state::ClosureSummary>> {
    match &value.kind {
        ExprKind::Closure(_) | ExprKind::ArrowFunction(_) => {
            ctx.closures.by_span.get(&value.span.start).cloned()
        }
        ExprKind::Variable(source) => ctx
            .closures
            .by_var
            .get(&mir_types::Name::from(source.trim_start_matches('$')))
            .cloned(),
        ExprKind::PropertyAccess(_) => callee_closure(value, ctx, db, file),
        ExprKind::CallableCreate(_) => callable_summary(value, db, file)
            .or_else(|| method_callable_summary(value, ctx, db, file)),
        ExprKind::FunctionCall(_) | ExprKind::MethodCall(_) | ExprKind::StaticMethodCall(_) => {
            returned_closure(value, ctx, db, file)
        }
        _ => None,
    }
}

/// Whether a method's declared return type, or its inferred one when it declares none, can be a
/// closure.
fn method_returns_closure(
    db: &dyn crate::db::MirDatabase,
    owner: &str,
    method_lower: &str,
    declared: Option<&mir_types::Type>,
) -> bool {
    match declared {
        Some(declared) => may_return_closure(Some(declared)),
        None => may_return_closure(
            crate::db::inferred_method_return_type_demand(db, owner, method_lower).as_deref(),
        ),
    }
}

/// Whether a declared return type can be a closure.
fn may_return_closure(ty: Option<&mir_types::Type>) -> bool {
    ty.is_some_and(|ty| {
        ty.types.iter().any(|a| match a {
            mir_types::Atomic::TClosure { .. } | mir_types::Atomic::TCallable { .. } => true,
            mir_types::Atomic::TNamedObject { fqcn, .. } => fqcn
                .as_ref()
                .trim_start_matches('\\')
                .eq_ignore_ascii_case("Closure"),
            _ => false,
        })
    })
}

/// The closure a call of the program's own function or method returns, by its summary; only
/// callees declaring a closure or callable return type are asked.
fn returned_closure(
    call: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<std::sync::Arc<crate::flow_state::ClosureSummary>> {
    if !db.taint_analysis() {
        return None;
    }
    let summary = match &call.kind {
        ExprKind::FunctionCall(fc) => {
            let name = fc.name.kind.function_ref(db, file)?;
            let (_, func) = name.find(db, file)?;
            let returns_closure = match func.return_type.as_deref() {
                Some(declared) => may_return_closure(Some(declared)),
                None => may_return_closure(
                    crate::db::inferred_function_return_type_from(db, file, func.fqn.as_ref())
                        .as_deref(),
                ),
            };
            if !returns_closure {
                return None;
            }
            crate::db::function_taint_summary(db, file, func.fqn.as_ref())?
        }
        ExprKind::MethodCall(mc) => {
            let ExprKind::Identifier(method) = &mc.method.kind else {
                return None;
            };
            let method = crate::util::php_ident_lowercase(method.as_ref());
            // `$f->bindTo($object)` copies the closure with another `$this`.
            if method == "bindto" {
                if let Some(closure) = callee_closure(&mc.object, ctx, db, file) {
                    return Some(closure);
                }
            }
            let class = match &unwrap_parens(&mc.object).kind {
                ExprKind::New(new) => {
                    std::sync::Arc::from(new.class.kind.resolve_name_ref(db, file)?)
                }
                _ => receiver_classes(&mc.object, ctx, db, file)
                    .into_iter()
                    .next()?,
            };
            let here = crate::db::Fqcn::from_str(db, &class);
            let (owner, def) = crate::db::find_method_in_chain(db, here, &method)?;
            if !method_returns_closure(db, owner.as_ref(), &method, def.return_type.as_deref()) {
                return None;
            }
            crate::db::method_taint_summary(db, file, owner.as_ref(), &method)?
        }
        ExprKind::StaticMethodCall(smc)
            if smc.class.kind.resolve_name_ref(db, file).as_deref() == Some("Closure")
                && matches!(&smc.method.kind, ExprKind::Identifier(m) if m.eq_ignore_ascii_case("bind")) =>
        {
            // `Closure::bind($f, ...)` copies `$f` with another `$this`; its parameters stay.
            let bound = crate::taint_guard::positional_arg(&smc.args, 0)?;
            return assigned_closure(unwrap_parens(bound), ctx, db, file);
        }
        ExprKind::StaticMethodCall(smc) => {
            let ExprKind::Identifier(method) = &smc.method.kind else {
                return None;
            };
            let method = crate::util::php_ident_lowercase(method.as_ref());
            let class = smc.class.kind.resolve_name_ref(db, file)?;
            let class = match class.as_str() {
                "self" | "static" => ctx.self_fqcn.as_deref()?.to_string(),
                named => named.to_string(),
            };
            let here = crate::db::Fqcn::from_str(db, &class);
            let (owner, def) = crate::db::find_method_in_chain(db, here, &method)?;
            if !method_returns_closure(db, owner.as_ref(), &method, def.return_type.as_deref()) {
                return None;
            }
            crate::db::method_taint_summary(db, file, owner.as_ref(), &method)?
        }
        _ => return None,
    };
    summary.return_closure.as_ref().map(HeldClosure::to_closure)
}

/// The closure another method of the class leaves in `$this->prop`.
fn class_prop_closure(
    prop: &str,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<std::sync::Arc<crate::flow_state::ClosureSummary>> {
    if !db.taint_analysis() {
        return None;
    }
    let class = ctx.self_fqcn.as_deref()?;
    let key = crate::db::taint_sources::prop_key(prop, false);
    let mut held: Option<HeldClosure> = None;
    for (owner, method) in
        crate::db::taint_sources::class_property_closure_writers(db, file, class, key)
    {
        let Some(summary) =
            crate::db::method_taint_summary(db, file, owner.as_str(), method.as_str())
        else {
            continue;
        };
        for (_, closure) in summary
            .prop_closures
            .iter()
            .filter(|(p, _)| p.as_str() == prop)
        {
            match &mut held {
                Some(existing) => existing.absorb(closure.clone()),
                None => held = Some(closure.clone()),
            }
        }
    }
    held.map(|h| h.to_closure())
}

/// The summary of a first-class callable of a method (`$object->name(...)`), laid out like a
/// closure's; flows through the receiver's properties are left out.
fn method_callable_summary(
    callable: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<std::sync::Arc<crate::flow_state::ClosureSummary>> {
    if !db.taint_analysis() {
        return None;
    }
    let (class, method) = callback_method(callable, ctx, db, file)?;
    method_as_closure(&class, &method, db, file)
}

/// `$handler($x)` on an object of one class runs its `__invoke()`.
fn invoked_object_summary(
    var: &str,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<std::sync::Arc<crate::flow_state::ClosureSummary>> {
    if !db.taint_analysis() {
        return None;
    }
    let ty = ctx.get_var(var.trim_start_matches('$'));
    let [mir_types::Atomic::TNamedObject { fqcn, .. }] = &ty.types[..] else {
        return None;
    };
    invoked_class_summary(fqcn, db, file)
}

fn invoked_class_summary(
    fqcn: &str,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<std::sync::Arc<crate::flow_state::ClosureSummary>> {
    if !db.taint_analysis() || fqcn.eq_ignore_ascii_case("Closure") {
        return None;
    }
    let (owner, _) = crate::db::find_method_respecting_precedence(
        db,
        crate::db::Fqcn::from_str(db, fqcn),
        "__invoke",
    )?;
    let mut summary = method_as_closure(fqcn, "__invoke", db, file)?;
    // A body reaching no sink still returns what it reads.
    if let Some(returned) = crate::db::method_taint_summary(db, file, &owner, "__invoke") {
        let arity = summary.params.len().min(MAX_TRACKED_PARAMS);
        let returns = (0..arity).fold(returned.returns.concrete(), |acc, slot| {
            acc | Taint::label(slot, returned.returns.param_kinds(slot))
        });
        std::sync::Arc::make_mut(&mut summary).summary.returns |= returns;
    }
    Some(summary)
}

/// A method's summary laid out like a closure's; flows through the receiver's properties are
/// left out.
fn method_as_closure(
    class: &str,
    method: &str,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<std::sync::Arc<crate::flow_state::ClosureSummary>> {
    let here = crate::db::Fqcn::from_str(db, class);
    let (_, def) = crate::db::find_method_in_chain(db, here, method)?;
    let params = named_params(&def.params);
    let mut summary = TaintSummary::default();
    if let Some(inferred) = crate::db::method_param_sinks(db, file, class, method) {
        let returns = inferred.returns;
        summary.returns = (0..params.len().min(MAX_TRACKED_PARAMS))
            .fold(returns.concrete(), |acc, slot| {
                acc | Taint::label(slot, returns.param_kinds(slot))
            });
        summary.param_sinks = inferred
            .param_sinks
            .iter()
            .filter(|sink| inferred.prop_label(sink.param).is_none())
            .flat_map(|sink| {
                inferred
                    .slot_params(sink.param)
                    .into_iter()
                    .filter(|param| *param < params.len())
                    .map(|param| ParamSink {
                        param,
                        ..sink.clone()
                    })
            })
            .collect();
    }
    summary
        .param_sinks
        .extend(annotated_param_sinks(&def.params, &def.taint_sink_params));
    Some(std::sync::Arc::new(crate::flow_state::ClosureSummary {
        params: params
            .iter()
            .map(|p| (mir_types::Name::new(p.name.as_ref()), p.is_variadic))
            .collect(),
        summary,
        captures: Vec::new(),
    }))
}

/// The taint a captured variable carries inside a closure: its source taint,
/// and a slot past the closure's parameters standing for the enclosing body's
/// labels, which `captures` records.
pub fn captured_taint(outer: Taint, param_count: usize, captures: &mut Vec<Taint>) -> Taint {
    let slot = param_count + captures.len();
    if outer.labels().is_empty() || slot >= MAX_TRACKED_PARAMS {
        return outer.concrete();
    }
    captures.push(outer.labels());
    outer.concrete() | Taint::param(slot)
}

/// Variables an expression reads, in source order.
pub(crate) struct VariableReads(pub(crate) Vec<mir_types::Name>);

impl php_ast::owned::visitor::OwnedVisitor for VariableReads {
    type Break = ();

    fn visit_expr(&mut self, expr: &Expr) -> std::ops::ControlFlow<()> {
        if let ExprKind::Variable(name) = &expr.kind {
            let name = mir_types::Name::from(name.trim_start_matches('$'));
            if !self.0.contains(&name) {
                self.0.push(name);
            }
        }
        crate::recursion::walk_expr(self, expr)
    }
}

/// An arrow function's summary, from its body evaluated with labelled parameters.
pub fn arrow_summary(
    af: &php_ast::owned::ArrowFunctionExpr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> crate::flow_state::ClosureSummary {
    let mut body_ctx = ctx.clone();
    for param in af.params.iter() {
        body_ctx.set_var(param.name.as_str().unwrap_or(""), mir_types::Type::mixed());
    }
    let (params, captures) = seed_arrow_labels(af, ctx, &mut body_ctx);
    crate::flow_state::ClosureSummary {
        params,
        summary: TaintSummary {
            returns: expr_taint(&af.body, &body_ctx, db, file),
            ..TaintSummary::default()
        },
        captures,
    }
}

/// Label an arrow function's parameters in `body_ctx`, and move what the variables it reads
/// from the enclosing body carry into the slots past them; returns the parameters and captures.
pub fn seed_arrow_labels(
    af: &php_ast::owned::ArrowFunctionExpr,
    ctx: &FlowState,
    body_ctx: &mut FlowState,
) -> (Vec<(mir_types::Name, bool)>, Vec<Taint>) {
    let params: Vec<(mir_types::Name, bool)> = af
        .params
        .iter()
        .map(|p| {
            (
                mir_types::Name::new(p.name.as_str().unwrap_or("")),
                p.variadic,
            )
        })
        .collect();
    label_params(body_ctx, params.iter().map(|(n, _)| n.as_str()));
    let mut reads = VariableReads(Vec::new());
    let _ = php_ast::owned::visitor::OwnedVisitor::visit_expr(&mut reads, &af.body);
    let mut captures = Vec::new();
    for name in reads.0 {
        if params.iter().any(|(p, _)| *p == name) {
            continue;
        }
        let taint = captured_taint(ctx.var_taint(name.as_str()), params.len(), &mut captures);
        body_ctx.set_var_taint(name.as_str(), taint);
    }
    (params, captures)
}

/// Expressions passed for a closure's parameter `index`.
pub(super) fn closure_param_args<'e>(
    params: &[(mir_types::Name, bool)],
    args: &'e [php_ast::owned::Arg],
    index: usize,
) -> Vec<&'e Expr> {
    let Some((name, variadic)) = params.get(index) else {
        return Vec::new();
    };
    bound_arg_exprs(args, index, name.as_str(), *variadic, |key| {
        params.iter().any(|(p, _)| p.as_str() == key)
    })
}

pub(super) fn closure_call_taint(
    closure: &crate::flow_state::ClosureSummary,
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    closure
        .summary
        .call_result(closure_slot_taint(closure, args, ctx, db, file))
}

/// Taint a call of the closure `callee` leaves in its by-ref parameter `param`; `None` without a summary.
pub fn closure_out_taint(
    callee: &Expr,
    param: usize,
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<Taint> {
    let closure = callee_closure(callee, ctx, db, file)?;
    Some(
        closure
            .summary
            .out_result(param, closure_slot_taint(&closure, args, ctx, db, file)),
    )
}

/// Taint flowing into each label slot of a call of `closure` with `args`.
fn closure_slot_taint<'a>(
    closure: &'a crate::flow_state::ClosureSummary,
    args: &'a [php_ast::owned::Arg],
    ctx: &'a FlowState,
    db: &'a dyn crate::db::MirDatabase,
    file: &'a str,
) -> impl Fn(usize) -> Taint + 'a {
    move |slot| {
        closure.capture(slot).unwrap_or_else(|| {
            closure_param_args(&closure.params, args, slot)
                .into_iter()
                .fold(Taint::NONE, |acc, e| acc | expr_taint(e, ctx, db, file))
        })
    }
}

/// A callback named by a string (`'trim'`) or a first-class callable (`trim(...)`).
pub(super) fn callback_function<'e>(
    callback: &'e Expr,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<FunctionRef<'e>> {
    match &unwrap_parens(callback).kind {
        ExprKind::String(name) if !name.as_str().contains("::") => {
            Some(FunctionRef::from_text(name.as_str()))
        }
        ExprKind::CallableCreate(c) => match &c.kind {
            php_ast::owned::CallableCreateKind::Function(callee) => {
                callee.kind.function_ref(db, file)
            }
            _ => None,
        },
        _ => None,
    }
}

/// Class and lowercase method a `[$object, 'name']`, `[A::class, 'name']` or `'A::name'` callback calls.
fn callback_method(
    callback: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<(std::sync::Arc<str>, String)> {
    let lower = crate::util::php_ident_lowercase;
    match &unwrap_parens(callback).kind {
        ExprKind::String(name) => {
            let (class, method) = name.as_str().split_once("::")?;
            Some((std::sync::Arc::from(class), lower(method)))
        }
        ExprKind::Array(items) => {
            let [target, method] = &items[..] else {
                return None;
            };
            let ExprKind::String(method) = &method.value().kind else {
                return None;
            };
            let class = match &target.value().kind {
                ExprKind::String(class) => std::sync::Arc::from(class.as_str()),
                ExprKind::ClassConstAccess(cca) if matches!(&cca.member.kind, ExprKind::Identifier(m) if m.eq_ignore_ascii_case("class")) =>
                {
                    let class = cca.class.kind.resolve_name_ref(db, file)?;
                    match class.as_str() {
                        "self" | "static" => ctx.self_fqcn.as_deref()?.into(),
                        named => std::sync::Arc::from(named),
                    }
                }
                ExprKind::New(new) => {
                    std::sync::Arc::from(new.class.kind.resolve_name_ref(db, file)?)
                }
                _ => receiver_classes(target.value(), ctx, db, file)
                    .into_iter()
                    .next()?,
            };
            Some((class, lower(method.as_str())))
        }
        ExprKind::CallableCreate(c) => match &c.kind {
            php_ast::owned::CallableCreateKind::Method { object, method }
            | php_ast::owned::CallableCreateKind::NullsafeMethod { object, method } => {
                let ExprKind::Identifier(method) = &method.kind else {
                    return None;
                };
                let class = match &unwrap_parens(object).kind {
                    ExprKind::New(new) => {
                        std::sync::Arc::from(new.class.kind.resolve_name_ref(db, file)?)
                    }
                    _ => receiver_classes(object, ctx, db, file).into_iter().next()?,
                };
                Some((class, lower(method.as_ref())))
            }
            php_ast::owned::CallableCreateKind::StaticMethod { class, method } => {
                let ExprKind::Identifier(method) = &method.kind else {
                    return None;
                };
                let class = class.kind.resolve_name_ref(db, file)?;
                let class = match class.as_str() {
                    "self" | "static" => ctx.self_fqcn.as_deref()?.into(),
                    named => std::sync::Arc::from(named),
                };
                Some((class, lower(method.as_ref())))
            }
            _ => None,
        },
        _ => None,
    }
}

/// The object a `[$object, 'name']` or `$object->name(...)` callback calls its method on.
fn callback_receiver(callback: &Expr) -> Option<&Expr> {
    match &unwrap_parens(callback).kind {
        ExprKind::Array(items) => match &items[..] {
            [target, _] => Some(target.value()),
            _ => None,
        },
        ExprKind::CallableCreate(c) => match &c.kind {
            php_ast::owned::CallableCreateKind::Method { object, .. }
            | php_ast::owned::CallableCreateKind::NullsafeMethod { object, .. } => Some(object),
            _ => None,
        },
        _ => None,
    }
}

/// Taint of what calling `callback` returns when it receives `inputs`.
pub(super) fn callback_result(
    callback: &Expr,
    inputs: &[Taint],
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    let all = inputs.iter().fold(Taint::NONE, |acc, t| acc | *t);
    let input_for = |index: usize, variadic: bool| {
        let from = if variadic { index } else { inputs.len() };
        let first = inputs.get(index).copied().unwrap_or_default();
        inputs
            .get(from..)
            .unwrap_or_default()
            .iter()
            .fold(first, |acc, t| acc | *t)
    };
    if let Some(closure) = callee_closure(callback, ctx, db, file) {
        return closure.summary.call_result(|slot| {
            closure.capture(slot).unwrap_or_else(|| {
                input_for(slot, closure.params.get(slot).is_some_and(|(_, v)| *v))
            })
        });
    }
    let Some(name) = callback_function(callback, db, file) else {
        return method_callback_result(callback, inputs, ctx, db, file).unwrap_or(all);
    };
    if let Some(global) = name.global_name(db, file) {
        let lower = crate::util::php_ident_lowercase(global);
        if let Some(removed) = sanitized_kinds(&lower) {
            return all.without(removed);
        }
        if let Some(removed) = crate::frameworks::wordpress::sanitized_kinds(db, &lower) {
            return inputs.first().copied().unwrap_or_default().without(removed);
        }
        if let Some(restored) = unescaped_kinds(&lower) {
            return all.restore(restored);
        }
    }
    let Some((_, func)) = name.find(db, file) else {
        return all;
    };
    if func
        .return_type
        .as_deref()
        .is_some_and(|ty| ty.is_void() || is_injection_safe_type(ty))
    {
        return Taint::NONE;
    }
    match CalleeBody::of(func.location.as_ref(), file) {
        CalleeBody::Summarized if !demanding_taint(all, ctx).is_empty() => {
            crate::db::function_taint_summary(db, file, func.fqn.as_ref()).map_or(
                Taint::NONE,
                |s| {
                    s.call_result(|slot| {
                        input_for(slot, func.params.get(slot).is_some_and(|p| p.is_variadic))
                    })
                },
            )
        }
        CalleeBody::Summarized => Taint::NONE,
        _ => all,
    }
}

/// What a method callback of the program's own returns when it receives `inputs`; its
/// property labels stand for the receiver's properties.
fn method_callback_result(
    callback: &Expr,
    inputs: &[Taint],
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<Taint> {
    let (class, method) = callback_method(callback, ctx, db, file)?;
    let (owner, def) = crate::db::find_method_respecting_precedence(
        db,
        crate::db::Fqcn::from_str(db, &class),
        &method,
    )?;
    if def
        .return_type
        .as_deref()
        .is_some_and(|ty| ty.is_void() || is_injection_safe_type(ty))
    {
        return Some(Taint::NONE);
    }
    if CalleeBody::of(def.location.as_ref(), file) != CalleeBody::Summarized {
        return None;
    }
    let summary = crate::db::method_taint_summary(db, file, &owner, &method)?;
    let receiver = callback_receiver(callback);
    let params = &def.params;
    let input_for = |slot: usize| {
        let variadic = params.get(slot).is_some_and(|p| p.is_variadic);
        let first = inputs.get(slot).copied().unwrap_or_default();
        match variadic {
            true => inputs
                .get(slot..)
                .unwrap_or_default()
                .iter()
                .fold(first, |acc, t| acc | *t),
            false => first,
        }
    };
    Some(resolve_labels(summary.returns, |slot| {
        match summary.slot_params(slot).as_slice() {
            [] => summary.slot_taint(slot, receiver, params, &[], ctx, db, file),
            params => params
                .iter()
                .fold(Taint::NONE, |acc, p| acc | input_for(*p)),
        }
    }))
}

/// Names of the parameters `callback` declares, when it is a closure or a named function.
fn callback_param_names(
    callback: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<Vec<String>> {
    if let Some(closure) = callee_closure(callback, ctx, db, file) {
        return Some(closure.params.iter().map(|(n, _)| n.to_string()).collect());
    }
    let (_, func) = callback_function(callback, db, file)?.find(db, file)?;
    Some(func.params.iter().map(|p| p.name.to_string()).collect())
}

/// The arguments `call_user_func_array` binds to a callback's parameters, from an array literal.
fn array_literal_inputs<'e>(
    list: &'e Expr,
    callback: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<Vec<Option<&'e Expr>>> {
    let ExprKind::Array(elements) = &unwrap_parens(list).kind else {
        return None;
    };
    let keyed = elements
        .iter()
        .any(|el| matches!(literal_element_key(el), ElementKey::Named(_)));
    let names = if keyed {
        callback_param_names(callback, ctx, db, file)?
    } else {
        Vec::new()
    };
    let mut inputs: Vec<Option<&Expr>> = vec![None; names.len()];
    let mut position = 0;
    for el in elements {
        let slot = match literal_element_key(el) {
            ElementKey::Named(key) => names.iter().position(|n| n == key)?,
            ElementKey::Positional => {
                position += 1;
                position - 1
            }
            ElementKey::Unknown => return None,
        };
        if slot >= inputs.len() {
            inputs.resize(slot + 1, None);
        }
        inputs[slot] = Some(el.value());
    }
    Some(inputs)
}

/// Builtins that call a callback: the callback's argument index and, for each of its
/// parameters, the argument it receives.
pub(super) fn callback_inputs<'e>(
    fn_name_lower: &str,
    args: &'e [php_ast::owned::Arg],
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<(usize, Vec<Option<&'e Expr>>)> {
    let value = |index: usize| args.get(index).and_then(|a| a.value());
    let (callback_index, input_args): (usize, Vec<usize>) = match fn_name_lower {
        "array_map" => (0, (1..args.len().max(2)).collect()),
        "array_filter" | "array_walk" | "array_walk_recursive" => (1, vec![0]),
        "usort" | "uasort" | "uksort" => (1, vec![0, 0]),
        "array_reduce" => (1, vec![2, 0]),
        "preg_replace_callback" => (1, vec![2]),
        "call_user_func" if args.iter().all(|a| !a.unpack() && a.name.is_none()) => {
            (0, (1..args.len()).collect())
        }
        "call_user_func_array" if args.len() == 2 && args.iter().all(|a| a.name.is_none()) => {
            let callback = value(0)?;
            let inputs = array_literal_inputs(value(1)?, callback, ctx, db, file)?;
            return Some((0, inputs));
        }
        _ => return None,
    };
    Some((callback_index, input_args.into_iter().map(value).collect()))
}

/// Result taint of a builtin that calls a callback on its input.
pub(super) fn callback_builtin_taint(
    fn_name_lower: &str,
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<Taint> {
    let (callback_index, input_args) = callback_inputs(fn_name_lower, args, ctx, db, file)?;
    let arg_taint = |index: usize| {
        args.get(index)
            .and_then(|a| a.value())
            .map_or(Taint::NONE, |v| expr_taint(v, ctx, db, file))
    };
    let inputs: Vec<Taint> = input_args
        .iter()
        .map(|v| v.map_or(Taint::NONE, |v| expr_taint(v, ctx, db, file)))
        .collect();
    let callback = args.get(callback_index).and_then(|a| a.value());
    let called = || {
        callback.map_or(Taint::NONE, |cb| {
            callback_result(cb, &inputs, ctx, db, file)
        })
    };
    Some(match fn_name_lower {
        "array_map" => called(),
        // Only elements the named check accepted are kept.
        "array_filter" => {
            let kept_safe = callback
                .and_then(|cb| match &unwrap_parens(cb).kind {
                    ExprKind::String(name) => crate::taint_guard::value_check_safe_kinds(
                        &crate::util::php_ident_lowercase(name.as_str()),
                    ),
                    _ => None,
                })
                .filter(|_| args.len() == 2)
                .unwrap_or(Taint::NONE);
            arg_taint(0).without(kept_safe)
        }
        "array_reduce" => arg_taint(2) | called(),
        "preg_replace_callback" => arg_taint(2) | called(),
        // A callback that isn't a literal name or closure is data the call result may carry.
        "call_user_func" | "call_user_func_array" => {
            let literal = callback.is_some_and(|cb| {
                callee_closure(cb, ctx, db, file).is_some()
                    || callback_function(cb, db, file).is_some()
            });
            called() | if literal { Taint::NONE } else { arg_taint(0) }
        }
        _ => return None,
    })
}

/// Taint `array_walk` leaves in the array when its callback is a closure taking the value by
/// reference: what the closure leaves in that parameter, given the array's taint.
pub fn walked_array_taint(
    fn_name_lower: &str,
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<Taint> {
    if !matches!(fn_name_lower, "array_walk" | "array_walk_recursive")
        || args.iter().any(|a| a.name.is_some() || a.unpack())
    {
        return None;
    }
    let callback = args.get(1)?.value()?;
    let takes_value_by_ref = match &unwrap_parens(callback).kind {
        ExprKind::Closure(c) => c.params.first().is_some_and(|p| p.by_ref),
        ExprKind::Variable(name) => ctx.get_var(name).types.iter().any(|a| {
            matches!(a, mir_types::Atomic::TClosure { data }
                if data.params.first().is_some_and(|p| p.is_byref))
        }),
        _ => false,
    };
    if !takes_value_by_ref {
        return None;
    }
    let closure = callee_closure(callback, ctx, db, file)?;
    let walked = args_taint(&args[..1], ctx, db, file) | args_taint(&args[2..], ctx, db, file);
    Some(
        closure
            .summary
            .out_result(0, |slot| closure.capture(slot).unwrap_or(walked)),
    )
}

/// Report data a callback builtin hands to a callback whose body reaches a sink.
pub fn check_callback_sinks(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    fn_name_lower: &str,
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    span: php_ast::Span,
) {
    let Some((callback_index, input_args)) =
        callback_inputs(fn_name_lower, args, ctx, ea.db, &ea.file)
    else {
        return;
    };
    let Some(callback) = args.get(callback_index).and_then(|a| a.value()) else {
        return;
    };
    let Some((closure, param_sinks)) = callback_param_sinks(ea, callback, ctx) else {
        return;
    };
    let mut emitted: Vec<mir_issues::IssueKind> = Vec::new();
    for sink in &param_sinks {
        if let Some(captured) = closure.as_ref().and_then(|c| c.capture(sink.param)) {
            ea.taint_summary
                .record_param_sinks(captured, sink.kinds, &sink.issue);
            continue;
        }
        let Some(value) = input_args.get(sink.param).copied().flatten() else {
            continue;
        };
        let taint = expr_taint(value, ctx, ea.db, &ea.file);
        ea.taint_summary
            .record_param_sinks(taint, sink.kinds, &sink.issue);
        if taint.concrete().intersects(sink.kinds) && !emitted.contains(&sink.issue) {
            emitted.push(sink.issue.clone());
            ea.emit_taint(sink.issue.clone(), span, value, sink.kinds, ctx);
        }
    }
}

/// The sinks inside the callable `callback` evaluates to, by its parameter position, with its
/// closure summary when it is a closure.
#[allow(clippy::type_complexity)]
fn callback_param_sinks(
    ea: &crate::expr::ExpressionAnalyzer<'_>,
    callback: &Expr,
    ctx: &FlowState,
) -> Option<(
    Option<std::sync::Arc<crate::flow_state::ClosureSummary>>,
    Vec<ParamSink>,
)> {
    let closure = callee_closure(callback, ctx, ea.db, &ea.file);
    let param_sinks = match &closure {
        Some(closure) => closure.summary.param_sinks.clone(),
        None => {
            let expand = |s: TaintSummary| -> Vec<ParamSink> {
                s.param_sinks
                    .iter()
                    .flat_map(|sink| {
                        s.slot_params(sink.param)
                            .into_iter()
                            .map(|param| ParamSink {
                                param,
                                ..sink.clone()
                            })
                    })
                    .collect()
            };
            if let Some(name) = callback_function(callback, ea.db, &ea.file) {
                let mut sinks =
                    crate::db::function_param_sinks(ea.db, &ea.file, name.resolve(ea.db, &ea.file))
                        .map(expand)
                        .filter(|sinks| !sinks.is_empty())
                        .or_else(|| {
                            callable_summary(callback, ea.db, &ea.file)
                                .map(|builtin| builtin.summary.param_sinks.clone())
                        })
                        .unwrap_or_default();
                if let Some((_, func)) = name.find(ea.db, &ea.file) {
                    sinks.extend(annotated_param_sinks(&func.params, &func.taint_sink_params));
                }
                sinks
            } else if let Some((class, method)) = callback_method(callback, ctx, ea.db, &ea.file) {
                let mut sinks = crate::db::method_param_sinks(ea.db, &ea.file, &class, &method)
                    .map(expand)
                    .unwrap_or_default();
                let here = crate::db::Fqcn::from_str(ea.db, &class);
                if let Some((_, def)) = crate::db::find_method_in_chain(ea.db, here, &method) {
                    sinks.extend(annotated_param_sinks(&def.params, &def.taint_sink_params));
                }
                sinks
            } else {
                return None;
            }
        }
    };
    Some((closure, param_sinks))
}

/// The parameter of the summarized body `callee` names, while it still holds its argument.
fn summarized_param_index(callee: &Expr, ctx: &FlowState) -> Option<usize> {
    if !ctx.summarizing_taint {
        return None;
    }
    let ExprKind::Variable(name) = &unwrap_parens(callee).kind else {
        return None;
    };
    let name = name.trim_start_matches('$');
    let index = ctx.param_slots.iter().position(|p| p.as_str() == name)?;
    (!ctx.var_taint(name).param_kinds(index).is_empty()).then_some(index)
}

/// Report data a callee hands to a callable argument it calls, through the closure's sinks.
#[allow(clippy::too_many_arguments)]
pub(super) fn check_param_call_sinks(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    ctx: &FlowState,
    callee: &TaintSummary,
    params: &[mir_codebase::DeclaredParam],
    args: &[php_ast::owned::Arg],
    receiver: Option<&Expr>,
    span: php_ast::Span,
) {
    let mut emitted: Vec<mir_issues::IssueKind> = Vec::new();
    for call in &callee.param_calls {
        let resolved: Vec<Taint> = call
            .args
            .iter()
            .map(|taint| {
                resolve_labels(*taint, |slot| {
                    callee.slot_taint(slot, receiver, params, args, ctx, ea.db, &ea.file)
                })
            })
            .collect();
        for callback in param_arg_exprs(params, args, call.param) {
            if let Some(param) = summarized_param_index(callback, ctx) {
                ea.taint_summary.record_param_call(param, resolved.clone());
                continue;
            }
            let Some((closure, sinks)) = callback_param_sinks(ea, callback, ctx) else {
                continue;
            };
            for sink in &sinks {
                if closure
                    .as_ref()
                    .is_some_and(|c| c.capture(sink.param).is_some())
                {
                    continue;
                }
                let Some(taint) = resolved.get(sink.param).copied() else {
                    continue;
                };
                ea.taint_summary
                    .record_param_sinks(taint, sink.kinds, &sink.issue);
                if !taint.concrete().intersects(sink.kinds) || emitted.contains(&sink.issue) {
                    continue;
                }
                emitted.push(sink.issue.clone());
                // Point the trace at the argument the data came in through.
                let value = (0..MAX_TRACKED_PARAMS)
                    .filter(|slot| !call.args[sink.param].param_kinds(*slot).is_empty())
                    .flat_map(|slot| {
                        callee.slot_args(slot, params, args, &[], ctx, ea.db, &ea.file)
                    })
                    .find(|value| {
                        expr_taint(value, ctx, ea.db, &ea.file)
                            .concrete()
                            .intersects(sink.kinds)
                    })
                    .unwrap_or(callback);
                ea.emit_taint(sink.issue.clone(), span, value, sink.kinds, ctx);
            }
        }
    }
}

/// Report arguments a call of a closure passes to a sink inside it.
pub fn check_closure_call_sinks(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    callee: &Expr,
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    span: php_ast::Span,
) {
    let Some(closure) = callee_closure(callee, ctx, ea.db, &ea.file) else {
        if let Some(param) = summarized_param_index(callee, ctx) {
            let taints = args
                .iter()
                .take_while(|a| a.name.is_none() && !a.unpack())
                .map(|a| {
                    a.value()
                        .map_or(Taint::NONE, |v| expr_taint(v, ctx, ea.db, &ea.file))
                })
                .collect();
            ea.taint_summary.record_param_call(param, taints);
        }
        return;
    };
    let mut emitted: Vec<mir_issues::IssueKind> = Vec::new();
    for sink in &closure.summary.param_sinks {
        // Source data a capture holds was reported inside the closure's body.
        if let Some(captured) = closure.capture(sink.param) {
            ea.taint_summary
                .record_param_sinks(captured, sink.kinds, &sink.issue);
            continue;
        }
        for value in closure_param_args(&closure.params, args, sink.param) {
            let taint = expr_taint(value, ctx, ea.db, &ea.file);
            ea.taint_summary
                .record_param_sinks(taint, sink.kinds, &sink.issue);
            if taint.concrete().intersects(sink.kinds) && !emitted.contains(&sink.issue) {
                emitted.push(sink.issue.clone());
                ea.emit_taint(sink.issue.clone(), span, value, sink.kinds, ctx);
            }
        }
    }
}

/// Report arguments of a call `__call()` handles that reach a sink through its `$arguments` array.
pub fn check_magic_call_sinks(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    fqcn: &str,
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    span: php_ast::Span,
) {
    if !ea.db.taint_analysis() || args.is_empty() {
        return;
    }
    let values: Vec<&Expr> = args.iter().filter_map(|a| a.value()).collect();
    let taints: Vec<Taint> = values
        .iter()
        .map(|v| expr_taint(v, ctx, ea.db, &ea.file))
        .collect();
    if demanding_taint(taints.iter().fold(Taint::NONE, |acc, t| acc | *t), ctx).is_empty() {
        return;
    }
    let Some(summary) = crate::db::method_param_sinks(ea.db, &ea.file, fqcn, "__call") else {
        return;
    };
    let mut emitted: Vec<mir_issues::IssueKind> = Vec::new();
    let reaches_arguments = |sink: &ParamSink| summary.slot_params(sink.param).contains(&1);
    for sink in summary.param_sinks.iter().filter(|s| reaches_arguments(s)) {
        for (value, taint) in values.iter().zip(&taints) {
            ea.taint_summary
                .record_param_sinks(*taint, sink.kinds, &sink.issue);
            if taint.concrete().intersects(sink.kinds) && !emitted.contains(&sink.issue) {
                emitted.push(sink.issue.clone());
                ea.emit_taint(sink.issue.clone(), span, value, sink.kinds, ctx);
            }
        }
    }
}

/// A closure run through `$f->__invoke(...$args)` or `$f->call($newThis, ...$args)`, with the
/// arguments its parameters take.
pub(super) fn closure_method_call<'e>(
    mc: &'e php_ast::owned::MethodCallExpr,
    ctx: &FlowState,
) -> Option<(
    std::sync::Arc<crate::flow_state::ClosureSummary>,
    &'e [php_ast::owned::Arg],
)> {
    let ExprKind::Identifier(method) = &mc.method.kind else {
        return None;
    };
    let args = if method.eq_ignore_ascii_case("__invoke") {
        &mc.args[..]
    } else if method.eq_ignore_ascii_case("call") && !mc.args.is_empty() {
        &mc.args[1..]
    } else {
        return None;
    };
    let closure = match &unwrap_parens(&mc.object).kind {
        ExprKind::Variable(name) => ctx
            .closures
            .by_var
            .get(&mir_types::Name::from(name.trim_start_matches('$')))
            .cloned()?,
        _ => return None,
    };
    Some((closure, args))
}

/// Report arguments `$f->__invoke(...)` or `$f->call($newThis, ...)` passes to a sink inside the
/// closure `$f`.
pub fn check_closure_method_call_sinks(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    mc: &php_ast::owned::MethodCallExpr,
    ctx: &FlowState,
    span: php_ast::Span,
) {
    if let Some((_, args)) = closure_method_call(mc, ctx) {
        check_closure_call_sinks(ea, &mc.object, args, ctx, span);
    }
}
