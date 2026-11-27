use super::*;
use crate::ast_ext::NameRefExt as _;
use crate::ast_ext::NameResolveExt as _;
use mir_types::Name;
use php_ast::owned::Arg;

/// Longest receiver or callee source text quoted in a message.
const MAX_QUOTED: usize = 40;

/// Report tainted data passed to a call whose callee the analyzer can't resolve: neither a sink
/// nor a callee summary can be checked there, so the flow goes untraced.
pub fn check_untraced_call(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    ctx: &FlowState,
    args: &[Arg],
    span: php_ast::Span,
    describe: impl FnOnce(&crate::expr::ExpressionAnalyzer<'_>) -> (String, String),
) {
    if ctx.summarizing_taint {
        return;
    }
    let Some((value, kinds)) = args.iter().filter_map(|a| a.value()).find_map(|v| {
        let taint = (value_taint(v, ctx, ea.db, &ea.file) | key_names_taint(v, ctx)).concrete();
        (!taint.is_empty()).then_some((v, taint))
    }) else {
        return;
    };
    let (call, reason) = describe(ea);
    // One report per blind spot in a body: the reason names the expression that lost its type.
    if ea.issues.any(
        |i| matches!(&i.kind, mir_issues::IssueKind::UntracedTaint { reason: r, .. } if *r == reason),
    ) {
        return;
    }
    let trace = ea.taint_trace(value, kinds, ctx);
    let mut issue = ea.build_issue(
        mir_issues::IssueKind::UntracedTaint { call, reason },
        mir_issues::Severity::Warning,
        span,
    );
    issue.taint_trace = trace;
    ea.issues.add(issue);
}

/// `$db->query()`, quoting the receiver's source when it is short.
pub fn untraced_method_call(source: &str, receiver: &Expr, method: &str) -> String {
    match quoted_source(source, receiver) {
        Some(text) => format!("{text}->{method}()"),
        None => format!("->{method}()"),
    }
}

/// `$callback()`, quoting the callee's source when it is short.
pub fn untraced_dynamic_call(source: &str, callee: &Expr) -> String {
    match quoted_source(source, callee) {
        Some(text) => format!("{text}()"),
        None => "the dynamic call".to_string(),
    }
}

/// `$class::create()`, quoting the class expression's source when it is short.
pub fn untraced_static_call(source: &str, class: &Expr, method: &str) -> String {
    match quoted_source(source, class) {
        Some(text) => format!("{text}::{method}()"),
        None => format!("::{method}()"),
    }
}

fn quoted_source<'s>(source: &'s str, expr: &Expr) -> Option<&'s str> {
    let text = source
        .get(expr.span.start as usize..expr.span.end as usize)?
        .trim();
    (!text.is_empty() && text.len() <= MAX_QUOTED && !text.contains('\n')).then_some(text)
}

/// Why the value `expr` has no known type: where its type was lost. Names the expression, so
/// one reason stands for one blind spot.
pub fn unknown_type_reason(
    ea: &crate::expr::ExpressionAnalyzer<'_>,
    expr: &Expr,
    ctx: &FlowState,
) -> String {
    crate::recursion::ensure_stack(|| unknown_type_reason_inner(ea, expr, ctx))
}

fn unknown_type_reason_inner(
    ea: &crate::expr::ExpressionAnalyzer<'_>,
    expr: &Expr,
    ctx: &FlowState,
) -> String {
    let (db, file, source) = (ea.db, &*ea.file, ea.source);
    let expr = unwrap_parens(expr);
    let text = || {
        quoted_source(source, expr)
            .unwrap_or("the value")
            .to_string()
    };
    match &expr.kind {
        ExprKind::Variable(var) => {
            let name = var.trim_start_matches('$');
            let key = Name::from(name);
            if let Some(origin) = ea.untyped_origins.get(&key) {
                origin.clone()
            } else if ctx.declared_var_types.contains_key(&key) {
                format!("parameter ${name} has no type")
            } else if ctx.byref_param_names.contains(&key) {
                format!("global ${name} has no known type")
            } else if !ctx.assigned_vars.contains(&key) {
                format!("${name} comes from outside this scope, such as an included file")
            } else {
                format!("${name} was assigned a value of unknown type")
            }
        }
        ExprKind::PropertyAccess(pa) | ExprKind::NullsafePropertyAccess(pa) => {
            let prop = crate::expr::helpers::extract_string_from_expr(&pa.property);
            let object_is_this = matches!(&unwrap_parens(&pa.object).kind,
                ExprKind::Variable(v) if v.trim_start_matches('$') == "this");
            match (
                prop,
                object_is_this.then_some(ctx.self_fqcn.as_deref()).flatten(),
            ) {
                (Some(prop), Some(class)) => format!("property {class}::${prop} has no type"),
                (Some(_), None) => format!("{} has no known type", text()),
                (None, _) => format!("the property of {} is chosen at runtime", text()),
            }
        }
        ExprKind::FunctionCall(fc) => match fc.name.kind.name_text() {
            Some(name) => {
                let fqn = name.trim_start_matches('\\');
                let global = fqn.rsplit('\\').next().unwrap_or(fqn);
                if crate::db::function_exists(db, fqn) || crate::db::function_exists(db, global) {
                    format!("{fqn}() has no return type")
                } else {
                    format!("{fqn}() is not defined")
                }
            }
            None => format!("{} returns a value of unknown type", text()),
        },
        ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) => {
            let Some(method) = crate::expr::helpers::extract_string_from_expr(&mc.method) else {
                return format!("{} returns a value of unknown type", text());
            };
            let receiver = chained_object_type(&mc.object, ctx, db, file)
                .filter(|ty| ty.types.iter().any(|a| a.named_object_fqcn().is_some()));
            match receiver {
                Some(ty) => method_reason(db, file, &ty, &method)
                    .unwrap_or_else(|| format!("{} returns a value of unknown type", text())),
                None if receiver_is_untyped(&mc.object, ctx, db, file) => {
                    unknown_type_reason_inner(ea, &mc.object, ctx)
                }
                None => format!("{} returns a value of unknown type", text()),
            }
        }
        ExprKind::StaticMethodCall(sc) => {
            let class = sc.class.kind.resolve_name_ref(db, file);
            let method = crate::expr::helpers::extract_string_from_expr(&sc.method);
            match (class, method) {
                (Some(class), Some(method)) => format!("{class}::{method}() has no return type"),
                _ => format!("{} returns a value of unknown type", text()),
            }
        }
        ExprKind::ArrayAccess(_) => {
            format!("{} is an element of an array of unknown values", text())
        }
        _ => format!("{} has no known type", text()),
    }
}

/// Why `foreach ($iterable as $v)` binds `$v` to a value of unknown type.
pub fn untyped_element_reason(
    ea: &crate::expr::ExpressionAnalyzer<'_>,
    iterable: &Expr,
    iterable_ty: &mir_types::Type,
    ctx: &FlowState,
) -> String {
    if iterable_ty.is_mixed() {
        return unknown_type_reason(ea, iterable, ctx);
    }
    let iterable = unwrap_parens(iterable);
    let declared = match &iterable.kind {
        ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) => {
            let method = crate::expr::helpers::extract_string_from_expr(&mc.method);
            let class = chained_object_type(&mc.object, ctx, ea.db, &ea.file).and_then(|ty| {
                ty.types
                    .iter()
                    .find_map(|a| a.named_object_fqcn().map(str::to_string))
            });
            class.zip(method).map(|(class, method)| {
                let resolved = crate::db::resolve_receiver_fqcn(ea.db, &ea.file, &class);
                format!("{resolved}::{method}()")
            })
        }
        ExprKind::PropertyAccess(pa) => {
            let object_is_this = matches!(&unwrap_parens(&pa.object).kind,
                ExprKind::Variable(v) if v.trim_start_matches('$') == "this");
            crate::expr::helpers::extract_string_from_expr(&pa.property)
                .zip(object_is_this.then_some(ctx.self_fqcn.as_deref()).flatten())
                .map(|(prop, class)| format!("property {class}::${prop}"))
        }
        ExprKind::Variable(var)
            if ctx
                .declared_var_types
                .contains_key(&Name::from(var.trim_start_matches('$'))) =>
        {
            Some(format!("parameter ${}", var.trim_start_matches('$')))
        }
        _ => None,
    };
    match declared {
        Some(declared) => format!("{declared} has no element type"),
        None => match quoted_source(ea.source, iterable) {
            Some(text) => format!("the elements of {text} have no type"),
            None => "the iterated elements have no type".to_string(),
        },
    }
}

/// The first member of a union receiver that leaves `method` untyped: an unknown class, a
/// method only `__call()` answers, or one with no return type.
fn method_reason(
    db: &dyn crate::db::MirDatabase,
    file: &str,
    receiver: &mir_types::Type,
    method: &str,
) -> Option<String> {
    receiver.types.iter().find_map(|atomic| {
        let class = atomic.named_object_fqcn()?;
        let resolved = crate::db::resolve_receiver_fqcn(db, file, class);
        let fqcn = resolved.as_str();
        if !crate::db::class_exists(db, fqcn) {
            return Some(format!("class {fqcn} is not defined in the analyzed code"));
        }
        let here = crate::db::Fqcn::interned(db, Name::new(fqcn));
        match crate::db::find_method_in_chain(db, here, method) {
            Some((_, def)) => match def.return_type.as_deref() {
                None => Some(format!("{fqcn}::{method}() has no return type")),
                Some(ty) if ty.is_mixed() => Some(format!("{fqcn}::{method}() returns mixed")),
                Some(_) => None,
            },
            None if crate::db::has_method_in_chain(db, fqcn, "__call") => {
                Some(format!("{fqcn}::{method}() is answered by __call()"))
            }
            None => Some(format!("{fqcn}::{method}() is not declared")),
        }
    })
}

/// Whether `expr`'s own type is unknown, so the reason lies further down the chain.
fn receiver_is_untyped(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> bool {
    match &unwrap_parens(expr).kind {
        ExprKind::Variable(var) => ctx.get_var(var).is_mixed(),
        ExprKind::MethodCall(_) | ExprKind::NullsafeMethodCall(_) => {
            chained_object_type(expr, ctx, db, file).is_none_or(|ty| ty.is_mixed())
        }
        _ => false,
    }
}
