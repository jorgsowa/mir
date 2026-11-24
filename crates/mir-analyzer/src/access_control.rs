//! WordPress hook handlers that change site state without checking who asks.

use crate::ast_ext::ByteStringExt as _;
use crate::ast_ext::NameResolveExt as _;
use php_ast::owned::{Arg, Expr, ExprKind};

use crate::db::access_facts::{
    closure_access_facts, handler_access, reachable_access, AccessFacts,
};
use crate::flow_state::FlowState;

/// Report `add_action('wp_ajax_*', ...)` and `admin_post_*` handlers, and `register_rest_route()`
/// endpoints for writing methods, whose handler changes site state without the checks it needs.
pub(crate) fn check_hook_registration(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    fn_name_lower: &str,
    args: &[Arg],
    ctx: &FlowState,
    span: php_ast::Span,
) {
    match fn_name_lower {
        "add_action" => check_ajax_action(ea, args, ctx, span),
        "register_rest_route" => check_rest_route(ea, args, ctx, span),
        _ => {}
    }
}

fn positional(args: &[Arg], index: usize) -> Option<&Expr> {
    args.get(index)
        .filter(|a| a.name.is_none())
        .and_then(|a| a.value())
}

/// The literal text a hook name starts with.
fn literal_prefix(expr: &Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::String(s) => Some(s.as_str().to_string()),
        ExprKind::Binary(b) if b.op == php_ast::ast::BinaryOp::Concat => literal_prefix(&b.left),
        ExprKind::InterpolatedString(parts) => match parts.first() {
            Some(php_ast::owned::StringPart::Literal(l)) => Some(l.as_str().to_string()),
            _ => None,
        },
        ExprKind::Parenthesized(inner) => literal_prefix(inner),
        _ => None,
    }
}

fn check_ajax_action(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    args: &[Arg],
    ctx: &FlowState,
    span: php_ast::Span,
) {
    let (Some(hook), Some(callback)) = (positional(args, 0), positional(args, 1)) else {
        return;
    };
    let Some(hook) = literal_prefix(hook) else {
        return;
    };
    // `nopriv` hooks serve visitors who aren't logged in: they may create content, but have no
    // business writing options, accounts, plugins or files.
    let public = hook.starts_with("wp_ajax_nopriv_") || hook.starts_with("admin_post_nopriv_");
    if !public && !hook.starts_with("wp_ajax_") && !hook.starts_with("admin_post_") {
        return;
    }
    let Some((handler, access)) = callback_access(ea, callback, ctx) else {
        return;
    };
    let (missing, who) = if public {
        if !access.writes_privileged || access.checks_capability {
            return;
        }
        (
            "a capability check (current_user_can())",
            "visitors who aren't logged in",
        )
    } else {
        if !access.writes_state {
            return;
        }
        let missing = match (access.checks_capability, access.checks_nonce) {
            (true, true) => return,
            (false, false) => "a capability check (current_user_can()) or a nonce check",
            (false, true) => "a capability check (current_user_can())",
            (true, false) => "a nonce check (check_ajax_referer())",
        };
        (missing, "any logged-in user")
    };
    emit(ea, handler, missing, who, span);
}

fn emit(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    handler: String,
    missing: &str,
    who: &str,
    span: php_ast::Span,
) {
    ea.emit(
        mir_issues::IssueKind::MissingAuthorizationCheck {
            handler,
            missing: missing.to_string(),
            who: who.to_string(),
        },
        mir_issues::Severity::Warning,
        span,
    );
}

/// The entries of a literal array, by string key.
fn entry<'e>(array: &'e Expr, key: &str) -> Option<&'e Expr> {
    let ExprKind::Array(items) = &array.kind else {
        return None;
    };
    items.iter().find_map(|item| {
        matches!(item.key.as_ref().map(|k| &k.kind), Some(ExprKind::String(k)) if k.as_str() == key)
            .then(|| item.value())
    })
}

/// Whether a `methods` value allows a method other than `GET`.
fn allows_writing_method(methods: Option<&Expr>) -> bool {
    let Some(methods) = methods else {
        return false;
    };
    let writes = |text: &str| {
        text.split(',')
            .any(|m| !matches!(m.trim().to_ascii_uppercase().as_str(), "GET" | "HEAD" | ""))
    };
    match &methods.kind {
        ExprKind::String(s) => writes(s.as_str()),
        ExprKind::Array(items) => items
            .iter()
            .any(|item| allows_writing_method(Some(item.value()))),
        ExprKind::ClassConstAccess(cca) => {
            matches!(&cca.member.kind, ExprKind::Identifier(name)
                if matches!(name.as_ref(), "CREATABLE" | "EDITABLE" | "DELETABLE" | "ALLMETHODS"))
        }
        _ => false,
    }
}

fn check_rest_route(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    args: &[Arg],
    ctx: &FlowState,
    span: php_ast::Span,
) {
    let Some(options) = positional(args, 2) else {
        return;
    };
    let endpoints: Vec<&Expr> = if entry(options, "callback").is_some() {
        vec![options]
    } else if let ExprKind::Array(items) = &options.kind {
        items
            .iter()
            .map(|item| item.value())
            .filter(|e| entry(e, "callback").is_some())
            .collect()
    } else {
        return;
    };
    for endpoint in endpoints {
        if !allows_writing_method(entry(endpoint, "methods")) {
            continue;
        }
        let open = match entry(endpoint, "permission_callback") {
            None => true,
            Some(permission) => matches!(&permission.kind,
                ExprKind::String(s) if s.as_str().trim_start_matches('\\') == "__return_true"),
        };
        if !open {
            continue;
        }
        let Some(callback) = entry(endpoint, "callback") else {
            continue;
        };
        let Some((handler, access)) = callback_access(ea, callback, ctx) else {
            continue;
        };
        if access.writes_state && !access.checks_capability {
            emit(
                ea,
                handler,
                "a permission_callback that checks a capability",
                "anyone",
                span,
            );
        }
    }
}

/// The handler a callback names and what it does, for a named function, a method of a known
/// class, or a closure.
fn callback_access(
    ea: &crate::expr::ExpressionAnalyzer<'_>,
    callback: &Expr,
    ctx: &FlowState,
) -> Option<(String, AccessFacts)> {
    let db = ea.db;
    let file = ea.file.as_ref();
    match &callback.kind {
        ExprKind::String(s) => {
            let name = s.as_str();
            let access = match name.split_once("::") {
                Some((class, method)) => handler_access(db, file, Some(class), method),
                None => handler_access(db, file, None, name),
            }?;
            Some((format!("{name}()"), access))
        }
        ExprKind::Array(items) if items.len() == 2 => {
            let (target, method) = (items[0].value(), items[1].value());
            let ExprKind::String(method) = &method.kind else {
                return None;
            };
            let class = match &target.kind {
                ExprKind::String(class) => class.as_str().trim_start_matches('\\').to_string(),
                ExprKind::ClassConstAccess(cca) if matches!(&cca.member.kind, ExprKind::Identifier(m) if m.eq_ignore_ascii_case("class")) => {
                    named_class(ea, &cca.class, ctx)?
                }
                _ => object_class(ea, target, ctx)?,
            };
            let access = handler_access(db, file, Some(&class), method.as_str())?;
            Some((format!("{class}::{}()", method.as_str()), access))
        }
        ExprKind::Closure(_) | ExprKind::ArrowFunction(_) => {
            let facts = closure_access_facts(db, file, ctx.self_fqcn.as_deref(), callback)?;
            Some(("closure".to_string(), reachable_access(db, file, facts)))
        }
        _ => None,
    }
}

/// The class a class reference names, with `self` and `static` taken as the enclosing class.
fn named_class(
    ea: &crate::expr::ExpressionAnalyzer<'_>,
    class: &Expr,
    ctx: &FlowState,
) -> Option<String> {
    match class.kind.resolve_name_ref(ea.db, &ea.file)?.as_str() {
        "self" | "static" => ctx.self_fqcn.as_deref().map(str::to_string),
        "parent" => ctx.parent_fqcn.as_deref().map(str::to_string),
        named => Some(named.to_string()),
    }
}

/// The class of the object an expression gives: `$this`, a variable of one class, `new X`, or
/// `X::getInstance()` returning an `X`.
fn object_class(
    ea: &crate::expr::ExpressionAnalyzer<'_>,
    expr: &Expr,
    ctx: &FlowState,
) -> Option<String> {
    match &expr.kind {
        ExprKind::Variable(var) if var.as_ref() == "this" => {
            ctx.self_fqcn.as_deref().map(str::to_string)
        }
        ExprKind::Variable(var) => match ctx.get_var(var.as_ref()).types.as_slice() {
            [mir_types::Atomic::TNamedObject { fqcn, .. }] => Some(fqcn.to_string()),
            _ => None,
        },
        ExprKind::New(new) => named_class(ea, &new.class, ctx),
        ExprKind::StaticMethodCall(call) => {
            let class = named_class(ea, &call.class, ctx)?;
            let ExprKind::Identifier(method) = &call.method.kind else {
                return None;
            };
            let lower = method.to_ascii_lowercase();
            let (_, def) = crate::db::find_method_respecting_precedence(
                ea.db,
                crate::db::Fqcn::from_str(ea.db, &class),
                &lower,
            )?;
            let declared = def.return_type.as_deref().map(|ty| ty.remove_null());
            match declared.as_ref().map(|ty| ty.types.as_slice()) {
                Some([mir_types::Atomic::TNamedObject { fqcn, .. }]) => Some(fqcn.to_string()),
                Some(
                    [mir_types::Atomic::TStaticObject { .. } | mir_types::Atomic::TSelf { .. }],
                ) => Some(class),
                None if matches!(lower.as_str(), "getinstance" | "instance" | "get_instance") => {
                    Some(class)
                }
                _ => None,
            }
        }
        ExprKind::Parenthesized(inner) => object_class(ea, inner, ctx),
        _ => None,
    }
}
