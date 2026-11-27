use crate::ast_ext::ArgExt as _;
use crate::ast_ext::ByteStringExt as _;
use crate::ast_ext::NameBareExt as _;
use crate::ast_ext::NameRefExt as _;
use crate::ast_ext::NameResolveExt as _;
use std::sync::Arc;

use php_ast::owned::{Expr, ExprKind, StaticMethodCallDynamicExpr, StaticMethodCallExpr};
use php_ast::Span;

use mir_issues::{IssueKind, Severity};
use mir_types::{Atomic, Type};

use mir_codebase::definitions::{AssertionKind, DeclaredParam};
use mir_types::Name;
use rustc_hash::FxHashMap;

use crate::expr::ExpressionAnalyzer;
use crate::flow_state::FlowState;
use crate::narrowing::extract_expr_guard_key;
use crate::symbol::ReferenceKind;

use super::args::{
    check_args, check_method_visibility_with_magic, distinct_spans_for_expansion,
    expand_sole_spread_arg, expr_can_be_passed_by_reference_owned,
    substitute_late_static_in_return, substitute_static_in_return, CheckArgsParams,
};
use super::method::resolve_method_from_db;
use super::CallAnalyzer;
use crate::generic::{
    build_class_bindings, check_template_bounds_with_inheritance, infer_arg_template_bindings,
    infer_template_bindings,
};

/// Widen scalar literal atomics to their base type before attaching an
/// inferred binding as a receiver's generic type param — mirrors
/// `expr::objects::widen_type_param` (kept separate since that module is
/// private to `expr`). Carrying a literal type param into the receiver
/// (e.g. `Box<42>` from `Box::make(42)`) is over-narrow and risks false
/// positives downstream (e.g. `$box->set(43)` where `set(T)` and `T=42`
/// would wrongly reject `43`).
fn widen_own_type_param(ty: &Type) -> Type {
    let mut out = Type::empty();
    out.from_docblock = ty.from_docblock;
    out.possibly_undefined = ty.possibly_undefined;
    for atomic in &ty.types {
        let widened = match atomic {
            Atomic::TLiteralInt(_) | Atomic::TIntRange { .. } => Atomic::TInt,
            Atomic::TLiteralString(_) => Atomic::TString,
            Atomic::TLiteralFloat(_, _) => Atomic::TFloat,
            Atomic::TTrue | Atomic::TFalse => Atomic::TBool,
            other => other.clone(),
        };
        out.add_type(widened);
    }
    out
}

fn extract_namespace(fqcn: &str) -> Option<&str> {
    if let Some(pos) = fqcn.rfind('\\') {
        Some(&fqcn[..pos])
    } else {
        None
    }
}

/// First namespace segment ("root namespace"), or `None` for the global namespace.
/// `@internal` (no argument) scopes a symbol to its root namespace, so any
/// sub-namespace under the same root may use it (Psalm semantics).
fn namespace_root(ns: Option<&str>) -> Option<&str> {
    ns.map(|n| n.trim_start_matches('\\'))
        .and_then(|n| n.split('\\').next())
        .filter(|seg| !seg.is_empty())
}

fn is_valid_class_name_type(ty: &Type) -> bool {
    // Class names must be strings or class-string types.
    // Mixed is allowed since it's already imprecise. Template params are
    // allowed because their bound may be a class-string.
    ty.contains(|t| {
        matches!(
            t,
            Atomic::TString
                | Atomic::TNonEmptyString
                | Atomic::TNonFalsyString
                | Atomic::TRefinedString { .. }
                | Atomic::TClassString(_)
                | Atomic::TLiteralString(_)
                | Atomic::TMixed
                | Atomic::TTemplateParam { .. }
        )
    })
}

fn is_object_atomic(t: &Atomic) -> bool {
    matches!(
        t,
        Atomic::TObject
            | Atomic::TObjectShape { .. }
            | Atomic::TNamedObject { .. }
            | Atomic::TStaticObject { .. }
            | Atomic::TSelf { .. }
            | Atomic::TParent { .. }
            | Atomic::TIntersection { .. }
            | Atomic::TNull
    )
}

/// If `ty` is a uniform single-class object type (possibly nullable), return
/// its FQCN so the static call can be resolved against it.  Returns `None`
/// for `object`, multi-class unions, or any non-object/non-null type component.
///
/// `$this::method()` and `$obj::method()` use LSB semantics at runtime; we
/// approximate here with the declared class, which is correct in the common
/// case and never produces a false positive.  Null is skipped — null safety
/// on `::` is a separate concern from class-string validity.
///
/// Also covers `$cls::method()` where `$cls` holds a known class-string
/// (`TClassString(Some(fqcn))`, e.g. `$cls = Foo::class;`) — otherwise this
/// call form skips method resolution/reference-recording entirely, unlike
/// its already-handled `$cls::$prop` / `$cls::CONST` siblings.
fn extract_object_fqcn(ty: &Type, ctx: &FlowState) -> Option<String> {
    let mut result: Option<String> = None;
    for atom in ty.types.iter() {
        let fqcn_str = match atom {
            Atomic::TNamedObject { fqcn, .. }
            | Atomic::TStaticObject { fqcn }
            | Atomic::TSelf { fqcn }
            | Atomic::TParent { fqcn } => fqcn.to_string(),
            Atomic::TClassString(Some(_)) => ctx.class_string_target(atom)?.to_string(),
            Atomic::TNull => continue, // nullable object: skip null, resolve against class
            _ => return None,
        };
        match &result {
            None => result = Some(fqcn_str),
            Some(existing) if *existing == fqcn_str => {}
            _ => return None,
        }
    }
    result
}

/// The concrete type args a `$var::method()`/`$this::method()` receiver
/// carries for its own class-level `@template` (e.g. `int` from a `Box<int>
/// $b` receiver in `$b::peek()`). Mirrors what `method.rs`'s instance-call
/// path reads straight off the `TNamedObject` atom — without this, a
/// receiver's own type args never reach the static-call template binding,
/// so a `@return T` leaks the raw template atom instead of resolving it.
fn extract_receiver_type_params(ty: &Type, fqcn: &str) -> Vec<Type> {
    ty.types
        .iter()
        .find_map(|atom| match atom {
            Atomic::TNamedObject {
                fqcn: f,
                type_params,
            } if f.as_ref() == fqcn => Some(type_params.to_vec()),
            _ => None,
        })
        .unwrap_or_default()
}

/// Resolve a syntactic literal class-name expression (`Foo::class` or a bare
/// string) to a concrete, existing FQCN — the two forms real code
/// overwhelmingly uses for `Closure::bind`'s/`bindTo`'s `$newScope` argument.
/// Anything else (an object expression, a dynamic name) resolves to `None`;
/// only tries to prove the class actually exists, never falls back to
/// guessing.
pub(crate) fn resolve_literal_class_scope(
    db: &dyn crate::db::MirDatabase,
    file: &str,
    expr: &php_ast::owned::Expr,
) -> Option<Arc<str>> {
    let resolved = match &expr.kind {
        ExprKind::ClassConstAccess(cca) if matches!(&cca.member.kind, ExprKind::Identifier(id) if id.eq_ignore_ascii_case("class")) => {
            cca.class.kind.resolve_name_ref(db, file)?
        }
        ExprKind::String(s) => crate::util::runtime_class_name(s.as_str()).to_string(),
        _ => return None,
    };
    crate::db::class_exists(db, &resolved).then(|| Arc::from(resolved.as_str()))
}

/// How a closure literal is rebound by `bind`/`bindTo`/`call`.
pub(crate) enum ClosureRebind {
    /// Rebound to a literal class scope.
    Scope(Arc<str>),
    /// Rebound to another object; `$this` is no longer the enclosing class.
    UnknownThis,
}

/// An object `$newScope` variable scopes the closure to its declared class.
fn resolve_object_var_scope(
    db: &dyn crate::db::MirDatabase,
    ctx: &FlowState,
    expr: &php_ast::owned::Expr,
) -> Option<Arc<str>> {
    let ExprKind::Variable(name) = &expr.kind else {
        return None;
    };
    let ty = ctx.get_var(name.as_ref());
    let [Atomic::TNamedObject { fqcn, .. }] = ty.types.as_slice() else {
        return None;
    };
    crate::db::class_exists(db, fqcn).then(|| Arc::from(*fqcn))
}

/// Classify a rebind from its `$newThis`/`$newScope` args. Rebinding to `$this`
/// (or unbinding with `null`) keeps the enclosing class.
pub(crate) fn closure_rebind(
    db: &dyn crate::db::MirDatabase,
    file: &str,
    ctx: &FlowState,
    new_this: Option<&php_ast::owned::Expr>,
    scope: Option<&php_ast::owned::Expr>,
) -> Option<ClosureRebind> {
    if let Some(scope) = scope.and_then(|e| {
        resolve_literal_class_scope(db, file, e).or_else(|| resolve_object_var_scope(db, ctx, e))
    }) {
        return Some(ClosureRebind::Scope(scope));
    }
    match &new_this?.kind {
        ExprKind::Null => None,
        ExprKind::Variable(v) if &**v == "this" => None,
        _ => Some(ClosureRebind::UnknownThis),
    }
}

/// `@param-closure-this` rebind for a closure literal passed to `params[index]`;
/// `static`/`self` resolve to `receiver` (the called class) when known.
pub(crate) fn closure_this_param_rebind(
    params: &[DeclaredParam],
    index: usize,
    arg: &php_ast::owned::Arg,
    receiver: Option<&str>,
) -> Option<ClosureRebind> {
    if arg.unpack() || arg.name.is_some() || !arg.value().is_some_and(is_closure_literal) {
        return None;
    }
    let param = params
        .get(index)
        .or_else(|| params.last().filter(|p| p.is_variadic))?;
    let ty = param.closure_this.as_deref()?;
    let [atom] = ty.types.as_slice() else {
        return None;
    };
    let scope = match atom {
        Atomic::TNamedObject { fqcn, .. } => fqcn.as_ref(),
        Atomic::TStaticObject { fqcn } | Atomic::TSelf { fqcn } => {
            receiver.unwrap_or(fqcn.as_ref())
        }
        _ => return None,
    };
    Some(ClosureRebind::Scope(Arc::from(scope)))
}

pub(crate) fn is_closure_literal(expr: &php_ast::owned::Expr) -> bool {
    match &expr.kind {
        ExprKind::Parenthesized(inner) => is_closure_literal(inner),
        ExprKind::Closure(_) | ExprKind::ArrowFunction(_) => true,
        _ => false,
    }
}

/// Rebind of `Closure::bind($closure, $newThis, $newScope)`.
fn static_closure_bind_rebind(
    ea: &ExpressionAnalyzer<'_>,
    call: &StaticMethodCallExpr,
    ctx: &FlowState,
) -> Option<ClosureRebind> {
    let arg = |i: usize| call.args.get(i).and_then(|a| a.value());
    let rebind = closure_rebind(ea.db, &ea.file, ctx, arg(1), arg(2))?;
    // Only a closure literal is known to receive the rebound `$this`.
    let literal_closure = arg(0).is_some_and(is_closure_literal);
    (literal_closure || matches!(rebind, ClosureRebind::Scope(_))).then_some(rebind)
}

/// Analyze `value` (the closure argument of `Closure::bind`) against its rebound
/// scope/`$this` instead of its lexically enclosing class.
pub(crate) fn analyze_with_scope_override(
    ea: &mut ExpressionAnalyzer<'_>,
    value: &php_ast::owned::Expr,
    ctx: &mut FlowState,
    rebind: &ClosureRebind,
) -> Type {
    let guard = crate::flow_state::ScopeOverrideGuard::apply_rebind(ctx, ea.db, rebind);
    let ty = ea.analyze(value, ctx);
    guard.restore(ctx);
    ty
}

/// Reads the arguments of a call whose callee can't be resolved, so their
/// variables still count as used.
fn analyze_args_unresolved(
    ea: &mut ExpressionAnalyzer<'_>,
    call: &StaticMethodCallExpr,
    ctx: &mut FlowState,
) -> Type {
    for value in call.args.iter().filter_map(|a| a.value()) {
        ea.analyze_arg(value, ctx);
        super::consume_arg_assignment(value, ctx);
    }
    Type::mixed()
}

impl CallAnalyzer {
    pub fn analyze_static_method_call<'a>(
        ea: &mut ExpressionAnalyzer<'a>,
        call: &StaticMethodCallExpr,
        ctx: &mut FlowState,
        span: Span,
    ) -> Type {
        let registers_route = match (
            &call.method.kind,
            call.class.kind.resolve_name_ref(ea.db, &ea.file),
        ) {
            (ExprKind::Identifier(method), Some(class)) => {
                crate::frameworks::laravel::is_route_registration(
                    ea.db,
                    class.as_str(),
                    &method.to_ascii_lowercase(),
                )
            }
            _ => false,
        };
        if !registers_route {
            return Self::analyze_static_method_call_inner(ea, call, ctx, span);
        }
        let outer = std::mem::replace(&mut ea.route_action_args, true);
        let ty = Self::analyze_static_method_call_inner(ea, call, ctx, span);
        ea.route_action_args = outer;
        ty
    }

    fn analyze_static_method_call_inner<'a>(
        ea: &mut ExpressionAnalyzer<'a>,
        call: &StaticMethodCallExpr,
        ctx: &mut FlowState,
        span: Span,
    ) -> Type {
        // `$obj::m()` dispatches on the object's class, which input cannot name.
        let object_receiver = match &call.class.kind {
            ExprKind::Variable(var) => {
                let ty = ctx.get_var(var.as_ref());
                !ty.types.is_empty() && ty.types.iter().all(|a| a.is_object())
            }
            _ => false,
        };
        if !call.class.kind.is_name_ref() && !object_receiver {
            crate::taint::check_callable_target(ea, &call.class, ctx, span);
        }
        let method_name = match &call.method.kind {
            ExprKind::Identifier(name) => name.as_ref(),
            _ => {
                crate::taint::check_callable_target(ea, &call.method, ctx, span);
                return analyze_args_unresolved(ea, call, ctx);
            }
        };

        let mut receiver_type_params: Vec<Type> = Vec::new();
        // Only a real object receiver ($this::, $obj::) is guaranteed concrete
        // at runtime — an abstract class can never be instantiated. A
        // class-string receiver ($cls = Foo::class; $cls::method()) can hold
        // the literal abstract class name itself, so it gets no such
        // guarantee and must still be checked below.
        let mut receiver_is_object_instance = false;
        // A literal class-name receiver (`Foo::bar()`, including `self`/`static`/
        // `parent`) is the only shape where an interface target is genuinely
        // invalid PHP (interfaces have no implementation to dispatch to). A
        // variable receiver (`$var::bar()`) — an object or class-string typed as
        // the interface — dispatches at runtime to whatever concrete class it
        // actually holds, which is valid PHP regardless of the declared type.
        let is_literal_class_receiver = call.class.kind.is_name_ref();
        let fqcn = match call.class.kind.resolve_name_ref(ea.db, &ea.file) {
            Some(name) => name,
            _ => {
                let ty = ea.analyze(&call.class, ctx);
                // $obj::method() / $this::method(): resolve against the object's class
                if let Some(fqcn) = extract_object_fqcn(&ty, ctx) {
                    if ty.is_nullable() && !ty.is_mixed() {
                        ea.emit(
                            IssueKind::PossiblyNullMethodCall {
                                method: method_name.to_string(),
                            },
                            Severity::Info,
                            call.class.span,
                        );
                    }
                    receiver_type_params = extract_receiver_type_params(&ty, &fqcn);
                    receiver_is_object_instance = ty.types.iter().any(|atom| {
                        matches!(
                            atom,
                            Atomic::TNamedObject { .. }
                                | Atomic::TStaticObject { .. }
                                | Atomic::TSelf { .. }
                                | Atomic::TParent { .. }
                        )
                    });
                    fqcn
                } else {
                    // All-object unions (Foo|Bar, object) are valid PHP — skip error
                    if !is_valid_class_name_type(&ty) && !ty.types.iter().all(is_object_atomic) {
                        ea.emit(
                            IssueKind::InvalidStringClass {
                                actual: ty.to_string(),
                            },
                            Severity::Warning,
                            call.class.span,
                        );
                    }
                    if ty.is_mixed() || ty.types.iter().all(|t| t.is_string()) {
                        crate::taint::check_untraced_call(ea, ctx, &call.args, span, |ea| {
                            let reason = if ty.is_mixed() {
                                crate::taint::unknown_type_reason(
                                    ea.db,
                                    &ea.file,
                                    ea.source,
                                    &call.class,
                                    ctx,
                                )
                            } else {
                                format!(
                                    "the class name in {} is chosen at runtime",
                                    crate::taint::untraced_dynamic_call(ea.source, &call.class)
                                        .trim_end_matches("()")
                                )
                            };
                            (
                                crate::taint::untraced_static_call(
                                    ea.source,
                                    &call.class,
                                    method_name,
                                ),
                                reason,
                            )
                        });
                    }
                    return analyze_args_unresolved(ea, call, ctx);
                }
            }
        };

        // A `@template T of static` bound reflects the actual late-static-bound
        // receiver at this call site, which is identical for `self::`/
        // `static::`/`parent::` — it's whatever `static::` would resolve to
        // here, regardless of which keyword was used to reach the method.
        // `$var::method()`/`$this::method()` calls (the `_` catch-all in
        // `resolve_static_class`) already carry their own concrete receiver
        // class in `fqcn` at this point, which is already correct.
        let is_self_static_or_parent_keyword = matches!(
            crate::util::php_ident_lowercase(&fqcn).as_str(),
            "self" | "static" | "parent"
        );
        let fqcn = resolve_static_class(&fqcn, ctx);
        let bound_receiver_fqcn: String = if is_self_static_or_parent_keyword {
            resolve_static_class("static", ctx)
        } else {
            fqcn.clone()
        };

        if is_literal_class_receiver {
            ea.record_class_ref(&fqcn, call.class.span);
            // Record a symbol on the class token itself so hover / go-to-definition
            // works when the cursor sits on the class name — including the
            // `self`/`parent`/`static` keywords, which `resolve_static_class`
            // has already mapped to a concrete FQCN.  Mirrors `new Foo` and
            // `instanceof Foo`.  Skip the literal keywords that failed to
            // resolve (e.g. `parent::` with no parent), which carry no class.
            if !matches!(fqcn.as_str(), "self" | "static" | "parent") {
                ea.record_symbol(
                    call.class.span,
                    ReferenceKind::ClassReference(Arc::from(fqcn.as_str())),
                    crate::symbol::class_token_type(&fqcn),
                );
            }
            // Check if the class is deprecated (skip self/static/parent)
            if !matches!(fqcn.as_str(), "self" | "static" | "parent") {
                let here = crate::db::Fqcn::from_str(ea.db, fqcn.as_str());
                if let Some(class) = crate::db::find_class_like(ea.db, here) {
                    if let Some(msg) = class.deprecated() {
                        ea.emit(
                            IssueKind::DeprecatedClass {
                                name: fqcn.clone(),
                                message: Some(msg.clone()).filter(|m| !m.is_empty()),
                            },
                            Severity::Info,
                            call.class.span,
                        );
                    }
                    // Check for case mismatch between the written class name and canonical
                    if let Some((used, canonical_str)) =
                        crate::fqcn_case_mismatch(fqcn.as_str(), class.fqcn().as_ref())
                    {
                        ea.emit(
                            IssueKind::WrongCaseClass {
                                used,
                                canonical: canonical_str,
                            },
                            Severity::Info,
                            call.class.span,
                        );
                    }
                }
            }
        }

        let fqcn_arc: Arc<str> = Arc::from(fqcn.as_str());
        let late_static_fqcn: Arc<str> =
            if matches!(bound_receiver_fqcn.as_str(), "self" | "static" | "parent") {
                fqcn_arc.clone()
            } else {
                Arc::from(bound_receiver_fqcn.as_str())
            };
        let method_name_lower = crate::util::php_ident_lowercase(method_name);
        if crate::security::checks_trusted_hosts(ea.db, &fqcn, &method_name_lower) {
            ctx.trusted_hosts_checked = true;
        }
        crate::taint::check_static_template_render(
            ea,
            &fqcn,
            &method_name_lower,
            &call.args,
            ctx,
            span,
        );
        if crate::taint::is_validator_make(&fqcn, &method_name_lower) {
            if let Some(rules) = crate::taint::validation_rules_arg(&call.args) {
                crate::taint::record_pending_validation(ctx, rules);
            }
        }
        if !is_self_static_or_parent_keyword {
            crate::taint::check_eloquent_mass_assignment(
                ea,
                &fqcn,
                &method_name_lower,
                &call.args,
                ctx,
                span,
            );
        }
        if let Some((value, kind)) =
            crate::taint::static_method_sink_value(ea.db, &fqcn, &method_name_lower, &call.args)
        {
            if kind == crate::taint::SinkKind::Shell {
                crate::taint::check_escaped_command_arguments(ea, value, ctx, span);
            }
            let file = ea.file.clone();
            let values = crate::security_value::Values {
                ctx: &*ctx,
                db: ea.db,
                file: &file,
            };
            // Libraries mark their own filtered HTML safe; only request data put there directly counts.
            let direct = match kind {
                crate::taint::SinkKind::Html => {
                    crate::taint::contains_request_value(value, &values)
                }
                // Only a client-chosen start moves a redirect off the site.
                crate::taint::SinkKind::Header => {
                    crate::taint::starts_with_request_value(value, &values)
                }
                _ => true,
            };
            let issue = kind.issue();
            if direct
                && crate::taint::reaches_sink(
                    value,
                    kind.taint(),
                    &issue,
                    ctx,
                    ea.db,
                    &ea.file,
                    ea.taint_summary,
                )
            {
                ea.emit_taint(issue, span, value, kind.taint(), ctx);
            }
        }
        // `parent::prepare($sql)` calls the method on `$this`.
        if is_self_static_or_parent_keyword {
            super::method::check_receiver_sinks(
                ea,
                &fqcn,
                &method_name_lower,
                &call.class,
                &call.args,
                ctx,
                span,
            );
        }

        // Pre-mark by-reference argument variables as defined before evaluating
        // the arguments, so passing an undefined variable to an out-param (e.g.
        // `Registry::build($items, $out)` where `$out` is `@param-out`) does
        // not produce a false UndefinedVariable.
        if let Some(pre_resolved) = resolve_method_from_db(ea.db, &fqcn_arc, &method_name_lower) {
            super::premark_byref_arg_vars(&pre_resolved.params, &call.args, ctx);
        }

        // `Closure::bind($closure, $newThis, $newScope)` rebinds not just
        // `$this` but the lexical scope used for private/protected
        // member-visibility checks inside the closure body (see `bind_scope`
        // below and its use in the arg loop). A literal class name (`Foo::class`/
        // `'Foo'`) resolves the scope; any other rebind only leaves `$this` unknown.
        let bind_scope = if fqcn_arc.as_ref() == "Closure" && method_name_lower == "bind" {
            static_closure_bind_rebind(ea, call, ctx)
        } else {
            None
        };

        let closure_this_params = resolve_method_from_db(ea.db, &fqcn_arc, &method_name_lower)
            .map(|r| r.params)
            .unwrap_or_default();
        let mut sole_spread_ty: Option<Type> = None;
        let mut arg_types: Vec<Type> = Vec::with_capacity(call.args.len());
        for (i, arg) in call.args.iter().enumerate() {
            // `None` is a PHP 8.6 partial-application placeholder (`?`/`...`)
            // — not yet modeled; keep positional slots aligned with `mixed`.
            let Some(value) = arg.value() else {
                arg_types.push(Type::mixed());
                continue;
            };
            let rebind = if i == 0 && bind_scope.is_some() {
                bind_scope.as_ref()
            } else {
                None
            };
            let param_rebind = closure_this_param_rebind(&closure_this_params, i, arg, Some(&fqcn));
            let ty = match rebind.or(param_rebind.as_ref()) {
                Some(scope) => analyze_with_scope_override(ea, value, ctx, scope),
                None => ea.analyze_arg(value, ctx),
            };
            super::consume_arg_assignment(value, ctx);
            if arg.unpack() {
                if call.args.len() == 1 {
                    sole_spread_ty = Some(ty.clone());
                }
                arg_types.push(super::unpacked_arg_type(ea, &ty, arg.span));
            } else {
                arg_types.push(ty);
            }
        }
        let mut arg_spans: Vec<Span> = call.args.iter().map(|a| a.span).collect();

        // Check if trying to call static method on an interface (not allowed)
        // — only for a literal class-name receiver; see `is_literal_class_receiver`.
        if is_literal_class_receiver && crate::db::class_exists(ea.db, &fqcn) {
            let here = crate::db::Fqcn::from_str(ea.db, fqcn_arc.as_ref());
            let is_interface = crate::db::find_class_like(ea.db, here)
                .map(|c| c.is_interface())
                .unwrap_or(false);
            if is_interface {
                ea.emit(
                    IssueKind::UndefinedClass { name: fqcn.clone() },
                    Severity::Error,
                    call.class.span,
                );
                return Type::mixed();
            }
        }

        // Closure::bind($closure, $newThis, $newScope = 'static'): ?Closure
        // Preserve the closure's params and return_type, update this_type
        if fqcn_arc.as_ref() == "Closure" && method_name_lower == "bind" {
            if let Some(closure_arg) = arg_types.first() {
                for atomic in &closure_arg.types {
                    if let mir_types::Atomic::TClosure { data } = atomic {
                        let new_this = arg_types.get(1).cloned().unwrap_or_else(Type::null);
                        let this_type = {
                            let non_null = new_this.remove_null();
                            if non_null.is_empty() {
                                None
                            } else {
                                Some(non_null)
                            }
                        };
                        let mut result = Type::single(mir_types::Atomic::TClosure {
                            data: Box::new(mir_types::atomic::ClosureData {
                                params: data.params.clone(),
                                return_type: data.return_type.clone(),
                                this_type,
                                is_pure: data.is_pure,
                                is_static: data.is_static,
                                rejects_surplus_args: data.rejects_surplus_args,
                                is_impure: data.is_impure,
                            }),
                        });
                        result.add_type(mir_types::Atomic::TNull);
                        return result;
                    }
                }
            }
            // If we can't determine the closure type from the first arg, fall through to stub resolution
        }

        // Closure::fromCallable('helper') / Closure::fromCallable('Foo::bar'):
        // a bare string callable argument is a real runtime reference, same as
        // call_user_func('name') — record it, or a function/method reachable
        // only this way is falsely flagged dead code.
        if fqcn_arc.as_ref() == "Closure" && method_name_lower == "fromcallable" {
            if let (Some(callback_ty), Some(&callback_span)) =
                (arg_types.first(), arg_spans.first())
            {
                super::callable::record_callable_string_ref(ea, ctx, callback_ty, callback_span);
            }
        }

        let anonymous_self = ctx.self_fqcn.as_deref() == Some(fqcn.as_str())
            && crate::flow_state::self_is_uncollected(ea.db, ctx);
        if let Some(own) = ctx
            .anon_members
            .as_ref()
            .filter(|_| anonymous_self)
            .and_then(|m| {
                m.methods
                    .get(&mir_types::Name::from(method_name_lower.as_str()))
            })
        {
            return own.clone();
        }
        let resolved = resolve_method_from_db(ea.db, &fqcn_arc, &method_name_lower).or_else(|| {
            let parent = ctx.parent_fqcn.as_ref().filter(|_| {
                ctx.self_fqcn.as_deref() == Some(fqcn.as_str())
                    && crate::flow_state::self_is_uncollected(ea.db, ctx)
            })?;
            resolve_method_from_db(ea.db, parent, &method_name_lower)
        });

        if let Some(resolved) = resolved {
            ea.record_ref(
                Arc::from(format!(
                    "meth:{}::{}",
                    resolved.owner_fqcn,
                    crate::util::php_ident_lowercase(method_name)
                )),
                call.method.span,
            );
            ea.check_no_discard(
                resolved.no_discard.as_deref(),
                || format!("method {}::{}", resolved.owner_fqcn, resolved.name),
                span,
            );
            if let Some(msg) = resolved.deprecated.clone() {
                ea.emit(
                    IssueKind::DeprecatedMethodCall {
                        class: fqcn.clone(),
                        method: method_name.to_string(),
                        message: Some(msg).filter(|m| !m.is_empty()),
                    },
                    Severity::Info,
                    span,
                );
            }
            // Detect call to an abstract method via an explicit class name.
            // `$this::method()` is self-referential too (LSB against the
            // current instance), same as the `self`/`static`/`parent`
            // keywords — otherwise it falls into the "explicit class name"
            // path below and produces a false `InvalidStaticInvocation` on
            // a non-static method, and drops `@psalm-self-out` narrowing.
            // Hoisted above the purity checks below — the immutable check
            // needs it too, to scope itself to a self/parent/$this call the
            // same way method.rs's instance-call counterpart scopes to $this.
            let is_self_parent_call = match &call.class.kind {
                ExprKind::Variable(name) => &**name == "this",
                kind => matches!(kind.name_bare(), Some("self" | "static" | "parent")),
            };
            // Purity check: a static call has no receiver to scope the
            // "only externally-visible mutations matter" exception to (unlike
            // instance calls on a local object) — any non-pure static/self::/
            // parent:: call inside a @pure function can touch static state,
            // so it's flagged unconditionally, mirroring the plain
            // function-call check in call/function.rs.
            if ctx.is_in_pure_fn && !resolved.is_pure {
                ea.emit(
                    IssueKind::ImpureMethodCall {
                        method: method_name.to_string(),
                    },
                    Severity::Warning,
                    span,
                );
            }
            // Immutability check: calling a non-mutation-free method via
            // self::/parent:: (i.e. still operating on the same $this) inside
            // a @psalm-immutable class or @psalm-mutation-free method may
            // indirectly mutate object state — mirrors method.rs's identical
            // check for the `$this->method()` call form, which this bypassed
            // entirely (only `is_pure` was ever checked for a static call).
            if ctx.is_in_immutable_method
                && !resolved.is_mutation_free
                && !resolved.is_pure
                && !resolved.is_static
                && is_self_parent_call
                && !crate::db::method_is_immutable_class_member(
                    ea.db,
                    &resolved.owner_fqcn,
                    &resolved.name,
                )
            {
                ea.emit(
                    IssueKind::ImpureMethodCall {
                        method: method_name.to_string(),
                    },
                    Severity::Warning,
                    span,
                );
            }
            // Same "argument passed into a not-provably-safe callee" check
            // as `new X(...)` and free-function calls — a genuinely static
            // call (`Foo::bar($this)`) or a variable-class-string call
            // (`$param::method($this)`) has no `$this`-mutation vector of
            // its own (unlike the self::/parent:: case just above), but can
            // still store/mutate an object argument reachable from `$this`/
            // a parameter just as easily as an instance method call can.
            if !is_self_parent_call
                && (ctx.is_in_immutable_method || ctx.is_in_external_mutation_free_method)
                && !resolved.is_pure
                && !resolved.is_mutation_free
            {
                for arg in call.args.iter() {
                    let Some(value) = arg.value() else { continue };
                    let Some(recv_name) = crate::expr::root_receiver_var(value) else {
                        continue;
                    };
                    let recv_stripped = recv_name.trim_start_matches('$');
                    let reachable = (ctx.is_in_immutable_method && recv_stripped == "this")
                        || (ctx.is_in_external_mutation_free_method
                            && recv_stripped != "this"
                            && ctx.param_names.contains(&Name::from(recv_stripped)));
                    if !reachable {
                        continue;
                    }
                    let arg_mutation_risk = crate::expr::assignment::resolve_chained_receiver_type(
                        value, ctx, ea.db, &ea.file,
                    )
                    .is_some_and(|ty| crate::call::arg_object_is_mutable(ea.db, &ty));
                    if arg_mutation_risk {
                        ea.emit(
                            IssueKind::ImpureMethodCall {
                                method: method_name.to_string(),
                            },
                            Severity::Warning,
                            span,
                        );
                        break;
                    }
                }
            }
            if method_name != resolved.name.as_ref()
                && method_name.eq_ignore_ascii_case(resolved.name.as_ref())
            {
                ea.emit(
                    IssueKind::WrongCaseMethod {
                        class: fqcn.clone(),
                        used: method_name.to_string(),
                        canonical: resolved.name.to_string(),
                    },
                    Severity::Info,
                    call.method.span,
                );
            }
            // static::, $this::, and $var:: (when $var holds an object) all
            // use LSB and resolve to the concrete runtime class — an abstract
            // class can never be instantiated, so an object receiver is
            // always a concrete instance. self::, parent::, an explicit class
            // name, and a class-string receiver (which may hold the literal
            // abstract class name itself) get no such guarantee.
            let uses_late_static_binding = if call.class.kind.is_name_ref() {
                call.class.kind.name_bare() == Some("static")
                    // `self` in a trait is the using class, which implements the trait's abstracts.
                    || (call.class.kind.name_bare() == Some("self")
                        && crate::flow_state::self_is_trait(ea.db, ctx))
            } else {
                receiver_is_object_instance
                    // A declared `class-string<Abstract>` (parameter, call result, property) names
                    // a concrete subclass; only a local may hold the literal abstract name.
                    || match &call.class.kind {
                        ExprKind::Variable(var) => ctx
                            .param_names
                            .contains(&Name::from(var.trim_start_matches('$'))),
                        ExprKind::ClassConstAccess(_) => false,
                        _ => true,
                    }
            };
            if resolved.is_abstract && !uses_late_static_binding {
                ea.emit(
                    IssueKind::AbstractMethodCall {
                        class: fqcn.clone(),
                        method: method_name.to_string(),
                    },
                    Severity::Error,
                    span,
                );
            }
            if !resolved.is_static
                && !method_name.starts_with("__")
                && !is_self_parent_call
                && !crate::db::has_method_in_chain(ea.db, fqcn.as_str(), "__callStatic")
                // `Ancestor::method()` from an instance method forwards `$this`, like `parent::`.
                && !(!ctx.inside_static_method
                    && ctx.self_fqcn.as_deref().is_some_and(|s| {
                        crate::db::extends_or_implements(ea.db, s, fqcn.as_str())
                    }))
            {
                ea.emit(
                    IssueKind::InvalidStaticInvocation {
                        class: fqcn.clone(),
                        method: method_name.to_string(),
                    },
                    Severity::Error,
                    span,
                );
            }
            // Detect non-static method called via self::/static:: from a static context.
            // Note: __callStatic only intercepts UNDEFINED methods, so we don't suppress here
            // when the method is explicitly defined as non-static.
            if !resolved.is_static
                && !method_name.starts_with("__")
                && is_self_parent_call
                && ctx.inside_static_method
            {
                ea.emit(
                    IssueKind::NonStaticSelfCall {
                        class: fqcn.clone(),
                        method: method_name.to_string(),
                    },
                    Severity::Error,
                    span,
                );
            }
            super::check_callee_throws(ea, ctx, &resolved.throws, span, true);
            super::check_immediately_invoked_closure_throws(
                ea,
                ctx,
                &resolved.params,
                &resolved.immediately_invoked_params,
                &call.args,
                span,
            );
            if resolved.is_internal || resolved.internal_scope.is_some() {
                let calling_ns = ea.db.file_namespace(&ea.file);
                let outside = match resolved.internal_scope.as_deref() {
                    Some(scope) => !super::method::namespace_within(calling_ns.as_deref(), scope),
                    None => {
                        namespace_root(calling_ns.as_deref())
                            != namespace_root(extract_namespace(&resolved.owner_fqcn))
                    }
                };
                // self::/static::/parent:: calls are self-calls; also allow when calling
                // on a class that is the current self (trait @internal methods included).
                let is_self_call = is_self_parent_call
                    || ctx
                        .self_fqcn
                        .as_deref()
                        .map(|s| s.eq_ignore_ascii_case(fqcn.as_str()))
                        .unwrap_or(false);
                if outside && !is_self_call {
                    ea.emit(
                        IssueKind::InternalMethod {
                            class: fqcn.clone(),
                            method: method_name.to_string(),
                        },
                        Severity::Warning,
                        span,
                    );
                }
            }
            // Only checked for genuinely static methods: a non-static method
            // called via `Foo::bar()`/self::/static:: already gets a more
            // precise `InvalidStaticInvocation`/`NonStaticSelfCall` above —
            // piling on a visibility error for the same call site is noise.
            if resolved.is_static {
                check_method_visibility_with_magic(
                    ea,
                    resolved.visibility,
                    &resolved.owner_fqcn,
                    &resolved.name,
                    ctx,
                    span,
                    "__callStatic",
                );
            }
            let mut arg_names: Vec<Option<String>> = call
                .args
                .iter()
                .map(|a| {
                    a.name
                        .as_ref()
                        .map(|n| crate::parser::name_to_string_owned(n).into_owned())
                })
                .collect();
            let mut arg_can_be_byref: Vec<bool> = call
                .args
                .iter()
                .map(|a| a.value().is_some_and(expr_can_be_passed_by_reference_owned))
                .collect();
            let mut has_spread = call.args.iter().any(|a| a.unpack());
            let mut arity_unknown = has_spread;
            // A sole spread arg over a literal, sequentially-keyed shape can be
            // expanded into one binding per element so each parameter (and
            // template-binding inference below) is checked individually instead
            // of only the first (see expand_sole_spread_arg). `arity_unknown`
            // stays true even after expansion — PHP allows extra/spread
            // positional args, so a concretely-known count still shouldn't
            // trigger TooFew/TooManyArguments.
            if let Some(expanded) = sole_spread_ty
                .take()
                .and_then(|t| expand_sole_spread_arg(&t))
            {
                arg_spans = distinct_spans_for_expansion(arg_spans[0], expanded.len());
                arg_names = expanded
                    .iter()
                    .map(|(name, _)| name.as_ref().map(|n| n.to_string()))
                    .collect();
                arg_can_be_byref = vec![false; expanded.len()];
                arg_types = expanded.into_iter().map(|(_, ty)| ty).collect();
                has_spread = false;
                arity_unknown = true;
            }
            // `Foo::bar()` has no receiver value to carry type params, so the
            // seed is empty and class-level bindings come solely from `fqcn`'s
            // own `@extends`/`@implements` chain. `$var::bar()`/`$this::bar()`
            // seeds `receiver_type_params` from the receiver's own concrete
            // type args (e.g. `int` from a `Box<int>` receiver) the same way
            // method.rs's instance-call path does, so a class-level `@template`
            // bound on the receiver resolves instead of leaking through raw.
            let class_tps = crate::db::class_template_params(ea.db, &fqcn).unwrap_or_default();
            let mut class_bindings = build_class_bindings(&class_tps, &receiver_type_params);
            let inherited_class_bindings =
                crate::db::inherited_template_bindings(ea.db, &fqcn, &class_bindings);
            // The resolved method's params/return/out-types are declared on
            // `resolved.owner_fqcn` — a bare template name in its signature
            // is the RECEIVER's own template only when the receiver itself
            // declares the method; otherwise it's scoped to the ancestor
            // that actually declares it (same collision the property-access/
            // instance-method-call/foreach/array-access sites already guard
            // against).
            if resolved.owner_fqcn.as_ref() == fqcn.as_str() {
                for (k, v) in inherited_class_bindings {
                    class_bindings.entry(k).or_insert(v);
                }
            } else {
                class_bindings.extend(inherited_class_bindings);
            }
            // Check class-level `@template T of Bound` here too, not only at
            // `new Box(...)`: a receiver typed `Box<NotAnimal>` by annotation
            // never passes through a constructor, whether or not the called
            // method declares its own template params.
            for (name, inferred, bound) in check_template_bounds_with_inheritance(
                ea.db,
                &class_bindings,
                &class_tps,
                &Default::default(),
                Some(bound_receiver_fqcn.as_str()),
            ) {
                ea.emit(
                    IssueKind::InvalidTemplateParam {
                        name: name.to_string(),
                        expected_bound: format!("{bound}"),
                        actual: format!("{inferred}"),
                    },
                    Severity::Error,
                    span,
                );
            }
            let mut param_bindings = class_bindings.clone();
            for tp in resolved.template_params.iter() {
                param_bindings.remove(&Name::from(tp.name.as_ref()));
            }
            let substituted_params: Vec<DeclaredParam>;
            let effective_params: &[DeclaredParam] = if param_bindings.is_empty() {
                &resolved.params
            } else {
                substituted_params = resolved
                    .params
                    .iter()
                    .map(|p| DeclaredParam {
                        ty: mir_codebase::wrap_param_type(
                            p.ty.as_ref()
                                .map(|t| t.substitute_templates(&param_bindings)),
                        ),
                        ..p.clone()
                    })
                    .collect();
                &substituted_params
            };
            // `__call` takes its arguments as an array, so a `@method` call never throws a TypeError.
            let strict_types = ea.strict_types;
            ea.strict_types &= !resolved.is_virtual;
            check_args(
                ea,
                CheckArgsParams {
                    fn_name: method_name,
                    params: effective_params,
                    arg_types: &arg_types,
                    arg_spans: &arg_spans,
                    arg_names: &arg_names,
                    arg_can_be_byref: &arg_can_be_byref,
                    call_span: span,
                    has_spread,
                    arity_unknown,
                    too_many_arity_unknown: false,
                    template_params: &resolved.template_params,
                    no_named_arguments: resolved.no_named_arguments,
                    ctx,
                    args: &call.args,
                },
            );
            ea.strict_types = strict_types;
            // `self::`/`static::`/`parent::`/`$this::` forwarding a
            // non-static method call still runs against the current `$this`
            // — a call we can't prove pure/mutation-free may reassign its
            // properties, staling narrowing recorded before the call.
            if is_self_parent_call
                && !resolved.is_static
                && !resolved.is_pure
                && !resolved.is_mutation_free
            {
                ctx.invalidate_prop_refined_receiver("this");
            }
            // A genuinely static call (`Foo::bar()`) has no receiver object,
            // but may still mutate `fqcn`'s own static properties — only
            // `is_pure` (not `is_mutation_free`, which is documented as
            // scoped to `$this`) is a trustworthy "touches nothing" signal
            // here, mirroring the `is_in_pure_fn` check above.
            if resolved.is_static && !resolved.is_pure && !resolved.inferred_mutation_free {
                ctx.invalidate_prop_refined_receiver(&fqcn);
            }
            // An object passed as an argument may have its own properties
            // reassigned inside a callee that isn't proven pure/external-
            // mutation-free, regardless of what's being called on.
            if !resolved.is_pure && !resolved.is_external_mutation_free {
                for arg in call.args.iter() {
                    if let Some(ExprKind::Variable(name)) = arg.value().map(|v| &v.kind) {
                        ctx.invalidate_prop_refined_receiver(name);
                    }
                }
            }

            let this_receiver = (is_self_parent_call && !resolved.is_static).then(|| Expr {
                kind: ExprKind::Variable("this".into()),
                span: call.class.span,
            });
            crate::taint::check_call_sinks(
                ea,
                ctx,
                &resolved.params,
                &call.args,
                &arg_types,
                this_receiver.as_ref(),
                &resolved.taint_sink_params,
                |db, file| {
                    crate::db::method_param_sinks(
                        db,
                        file,
                        &resolved.owner_fqcn,
                        &method_name_lower,
                    )
                },
                span,
            );

            let owner_fqcn = resolved.owner_fqcn.clone();
            let ret_raw = resolved.return_ty_raw;

            let method_bindings = if !resolved.template_params.is_empty() {
                let (bindings, unchecked) = infer_template_bindings(
                    ea.db,
                    &resolved.template_params,
                    effective_params,
                    &arg_types,
                    &arg_names,
                    Some(resolved.owner_fqcn.as_ref()),
                );
                // The method's own `@template ... of Bound`, checked for static
                // calls (`Foo::bar()`, `self::bar()`, `parent::bar()`) as for
                // instance-method and function calls.
                for (name, inferred, bound) in check_template_bounds_with_inheritance(
                    ea.db,
                    &bindings,
                    &resolved.template_params,
                    &unchecked,
                    Some(bound_receiver_fqcn.as_str()),
                ) {
                    let (kind, severity) = crate::generic::template_bound_issue(
                        ea.db,
                        method_name,
                        effective_params,
                        name,
                        inferred,
                        &bound,
                        ea.strict_types,
                    );
                    ea.emit(kind, severity, span);
                }
                // Only warn about template shadowing when the declaring class lives
                // in the file under analysis — mirrors method.rs's instance-call
                // check, using the class/method bindings computed above.
                let declared_here = crate::db::class_like_decl_file(
                    ea.db,
                    crate::db::Fqcn::from_str(ea.db, resolved.owner_fqcn.as_ref()),
                )
                .is_some_and(|f| f.as_ref() == ea.file.as_ref());
                if declared_here {
                    for key in bindings.keys() {
                        if class_bindings.contains_key(key) {
                            ea.emit(
                                IssueKind::ShadowedTemplateParam {
                                    name: key.to_string(),
                                },
                                Severity::Info,
                                span,
                            );
                        }
                    }
                }
                Some(bindings)
            } else {
                None
            };

            // The CLASS's own template (as opposed to `resolved.template_params`,
            // the METHOD's own separately-declared templates) isn't otherwise
            // bound for a bare `Foo::make(...)` call with no concretizing
            // subclass — infer it from the call's arguments the same way `new
            // Foo(...)` does for constructors (`infer_new_type_params`), so a
            // `@return static`/`@return T` on a static factory resolves to
            // the concrete type instead of leaking the bare class template. A
            // declared binding (from `@extends`/`@implements`, e.g. a
            // concretizing subclass) still takes precedence over one merely
            // inferred from this call's arguments.
            // A plain subclass that doesn't redeclare `@template` (`class
            // IntBox extends Box {}`) still shares Box's template slot, so
            // `IntBox::make(42)` must infer against Box's declared params —
            // walk up to the nearest ancestor that actually declares them.
            // (`class_tps` is already computed above, alongside `class_bindings`.)
            let class_arg_bindings: FxHashMap<Name, Type> = if class_tps.is_empty() {
                FxHashMap::default()
            } else {
                infer_arg_template_bindings(
                    ea.db,
                    &class_tps,
                    &resolved.params,
                    &arg_types,
                    &arg_names,
                )
                .0
                .into_iter()
                .map(|(name, ty)| (name, widen_own_type_param(&ty)))
                .collect()
            };
            let return_class_bindings: FxHashMap<Name, Type> = if class_arg_bindings.is_empty() {
                class_bindings.clone()
            } else {
                let mut merged = class_arg_bindings;
                for (name, ty) in class_bindings.iter() {
                    merged.insert(*name, ty.clone());
                }
                merged
            };
            // A method-level `@template T` shadows a same-named class template.
            let sig_class_bindings: std::borrow::Cow<'_, FxHashMap<Name, Type>> =
                if resolved.template_params.is_empty() {
                    std::borrow::Cow::Borrowed(&return_class_bindings)
                } else {
                    let mut b = return_class_bindings.clone();
                    for tp in resolved.template_params.iter() {
                        b.remove(&Name::from(tp.name.as_ref()));
                    }
                    std::borrow::Cow::Owned(b)
                };

            // `static`'s receiver type params come from the CLASS's own
            // template params, not the method's — attach them before
            // substituting `static`/`self` in the return type, or a bare
            // `@return static` resolves to an unparameterized `Box` and
            // erases them entirely.
            let own_type_params: Vec<Type> = class_tps
                .iter()
                .map(|tp| {
                    return_class_bindings
                        .get(&Name::from(tp.name.as_ref()))
                        .cloned()
                        .unwrap_or_else(Type::mixed)
                })
                .collect();

            let ret_substituted = substitute_late_static_in_return(
                ea.db,
                ret_raw,
                &fqcn_arc,
                &late_static_fqcn,
                &own_type_params,
            );
            let ret_substituted = if sig_class_bindings.is_empty() {
                ret_substituted
            } else {
                ret_substituted.substitute_templates(&sig_class_bindings)
            };
            let ret = match &method_bindings {
                Some(bindings) => ret_substituted.substitute_templates(bindings),
                None => ret_substituted,
            };
            let ret = crate::call::resolve_conditional_return(
                ret,
                ea.db,
                method_bindings.as_ref(),
                |param_name| {
                    // `@return ($this is X ? A : B)`: `self::method()`/
                    // `static::method()`/`parent::method()` still has a real
                    // `$this` when called from inside an instance method —
                    // resolve it to the same receiver `static`/`self` already
                    // substitutes into the return type above, instead of
                    // leaving it permanently unresolved (never a declared
                    // parameter).
                    if param_name == "this" {
                        return Some(Type::single(mir_types::Atomic::TNamedObject {
                            fqcn: Name::new(fqcn_arc.as_ref()),
                            type_params: own_type_params.clone().into(),
                        }));
                    }
                    crate::call::conditional_param_type(
                        ea.db,
                        Some(resolved.owner_fqcn.as_ref()),
                        &resolved.params,
                        &call.args,
                        &arg_types,
                        param_name,
                    )
                },
            );
            // Write @param-out types back to caller variables for by-ref params.
            // Substitute the same bindings the return type uses (class template
            // from `@extends`/inferred-from-args, then the method's own), so a
            // generic method's out-type resolves the class's bound type param
            // instead of leaking the bare template name to the caller.
            let mut out_bindings = return_class_bindings.clone();
            if let Some(mb) = &method_bindings {
                for (k, v) in mb.iter() {
                    out_bindings.insert(*k, v.clone());
                }
            }
            // A by-ref argument that's a property mutates it exactly as much
            // as an explicit write would, regardless of whether the param
            // also declares `@param-out` — checked in its own pass since the
            // loop below only ever runs for `@param-out`-declared params.
            for (i, param) in resolved.params.iter().enumerate() {
                if !param.is_byref {
                    continue;
                }
                if param.is_variadic {
                    for arg in call.args.iter().skip(i) {
                        let Some(value) = arg.value() else { continue };
                        ea.check_byref_arg_purity(value, ctx, value.span);
                    }
                } else if let Some(value) =
                    crate::call::resolve_named_arg_type_index(&resolved.params, &call.args, i)
                        .and_then(|idx| call.args.get(idx))
                        .and_then(|arg| arg.value())
                {
                    ea.check_byref_arg_purity(value, ctx, value.span);
                }
            }

            // A by-ref output parameter's written-back value derives from
            // the call's own arguments (e.g. `preg_match`'s `$matches`
            // derives from the tainted subject) — conservatively taint (or
            // clear) it the same "sticky" way `.=`/`??=` already treat
            // their own result, rather than leaving its taint bit untouched
            // from whatever it happened to hold before the call.
            let args_taint = crate::taint::args_taint(&call.args, ctx, ea.db, &ea.file);
            // The program's own method says what it writes through its summary, applied below.
            let summarized = crate::db::find_method_respecting_precedence(
                ea.db,
                crate::db::Fqcn::from_str(ea.db, resolved.owner_fqcn.as_ref()),
                &method_name_lower,
            )
            .is_some_and(|(_, m)| {
                crate::taint::CalleeBody::of(m.location.as_ref(), &ea.file)
                    == crate::taint::CalleeBody::Summarized
            });
            for (i, param) in resolved.params.iter().enumerate() {
                let Some(out_ty) = super::byref_written_type(param) else {
                    continue;
                };
                // `@param-out self`/`@param-out static` must resolve to the receiver's
                // concrete class, the same way `@return static` already does.
                let out_ty =
                    substitute_static_in_return(ea.db, out_ty, &fqcn_arc, &own_type_params);
                let out_ty = if out_bindings.is_empty() {
                    out_ty
                } else {
                    out_ty.substitute_templates(&out_bindings)
                };
                let out_ty =
                    super::resolve_conditional_return(out_ty, ea.db, Some(&out_bindings), |name| {
                        super::conditional_param_type(
                            ea.db,
                            Some(&resolved.owner_fqcn),
                            &resolved.params,
                            &call.args,
                            &arg_types,
                            name,
                        )
                    });
                if param.out_ty.is_none() && super::has_unbound_template(&out_ty) {
                    continue;
                }
                if param.is_variadic {
                    for arg in call.args.iter().skip(i) {
                        let Some(value) = arg.value() else { continue };
                        if let ExprKind::Variable(name) = &value.kind {
                            let var_name = name.as_ref().trim_start_matches('$');
                            ctx.set_var(var_name, out_ty.clone());
                            ctx.set_var_taint(var_name, args_taint);
                        }
                    }
                } else if let Some(value) =
                    crate::call::resolve_named_arg_type_index(&resolved.params, &call.args, i)
                        .and_then(|idx| call.args.get(idx))
                        .and_then(|arg| arg.value())
                {
                    if let ExprKind::Variable(name) = &value.kind {
                        let var_name = name.as_ref().trim_start_matches('$');
                        ctx.set_var(var_name, out_ty);
                        if !summarized {
                            ctx.set_var_taint(var_name, args_taint);
                        }
                    } else {
                        super::write_byref_element(ea, ctx, value, out_ty);
                    }
                }
            }

            let forwards_this = call.class.kind.name_bare().is_some_and(|id| {
                ["self", "static", "parent"]
                    .iter()
                    .any(|k| id.eq_ignore_ascii_case(k))
            });
            let this_receiver = forwards_this.then(|| php_ast::owned::Expr {
                kind: ExprKind::Variable("this".into()),
                span: call.class.span,
            });
            super::taint_byref_outputs(
                ea,
                ctx,
                &resolved.params,
                &call.args,
                this_receiver.as_ref(),
                || {
                    crate::db::find_method_respecting_precedence(
                        ea.db,
                        crate::db::Fqcn::from_str(ea.db, resolved.owner_fqcn.as_ref()),
                        &method_name_lower,
                    )
                    .and_then(|(_, m)| m.location.clone())
                },
                || {
                    crate::db::taint_sources::method_reads_source(
                        ea.db,
                        &ea.file,
                        resolved.owner_fqcn.as_ref(),
                        &method_name_lower,
                    )
                },
                || {
                    crate::db::method_taint_summary(
                        ea.db,
                        &ea.file,
                        resolved.owner_fqcn.as_ref(),
                        &method_name_lower,
                    )
                },
            );

            crate::taint_guard::apply_asserting_helper(
                ctx,
                || {
                    crate::db::find_method_respecting_precedence(
                        ea.db,
                        crate::db::Fqcn::from_str(ea.db, resolved.owner_fqcn.as_ref()),
                        &method_name_lower,
                    )
                    .and_then(|(_, m)| m.location.clone())
                },
                (
                    mir_types::Name::new(&resolved.owner_fqcn),
                    Some(mir_types::Name::new(&method_name_lower)),
                ),
                &call.args,
                ea.db,
                &ea.file,
            );

            // Bare-statement `@psalm-assert` — the static-call counterpart
            // of `call/function.rs`'s unconditional-assert block and
            // `call/method.rs`'s instance-call one. Reuses the exact
            // per-assertion body the conditional if-true/if-false dispatch
            // uses (`apply_one_assertion`), which this hand-duplicated loop
            // never did: it never read `assertion.param_key`, never handled
            // a variadic param, and never resolved a named argument.
            // `out_bindings` is the fully merged class + method template
            // scope computed above.
            for assertion in resolved
                .assertions
                .iter()
                .filter(|a| a.kind == AssertionKind::Assert)
            {
                crate::narrowing::apply_one_assertion(
                    assertion,
                    &resolved.params,
                    &call.args,
                    Some(&call.class),
                    ctx,
                    Some(&out_bindings),
                    ea.db,
                    &ea.file,
                );
            }

            // `@if-this-is X<Y>` on a method reached through self::/static::/
            // parent:: — the static-call twin of the instance-call handling in
            // `resolve_method_return`, which this path doesn't go through.
            // Also applies to `$var::staticMethod()` through an object-typed
            // variable (the `_` catch-all match arm above, which extracted
            // `fqcn`/`receiver_type_params` from the receiver's concrete type).
            let is_object_var_call = !call.class.kind.is_name_ref();
            if is_self_parent_call || is_object_var_call {
                if let Some(original_constraint) = resolved.if_this_is.clone() {
                    // Substitute this call's own inferred method-level
                    // template bindings (`out_bindings`, already the fully
                    // merged class + method map by this point) before the
                    // comparison — otherwise a constraint referencing the
                    // METHOD's own `@template` (as opposed to the class's,
                    // already resolved into `receiver_type_params`) always
                    // compared against a bare, unsubstituted atom and could
                    // never actually contradict. Mirrors the identical fix
                    // in `resolve_method_return` (call/method.rs).
                    let constraint = original_constraint.substitute_templates(&out_bindings);
                    let receiver_type_params = if is_self_parent_call {
                        extract_receiver_type_params(&ctx.get_var("this"), &fqcn_arc)
                    } else {
                        receiver_type_params.clone()
                    };
                    let constraint_has_params = constraint.types.iter().any(|a| {
                        matches!(a, Atomic::TNamedObject { type_params, .. } if !type_params.is_empty())
                    });
                    let receiver_has_unresolved_template = receiver_type_params.iter().any(|t| {
                        t.types
                            .iter()
                            .any(|a| matches!(a, Atomic::TTemplateParam { .. }))
                    });
                    if !receiver_has_unresolved_template
                        && (!receiver_type_params.is_empty() || !constraint_has_params)
                    {
                        let receiver = Type::single(Atomic::TNamedObject {
                            fqcn: Name::new(fqcn_arc.as_ref()),
                            type_params: receiver_type_params.to_vec().into(),
                        });
                        if !crate::subtype::is_subtype(ea.db, &receiver, &constraint) {
                            ea.emit(
                                IssueKind::IfThisIsMismatch {
                                    class: fqcn.clone(),
                                    method: method_name.to_string(),
                                    // Display the original (unsubstituted)
                                    // constraint — an unbindable method
                                    // template defaults to mixed, which
                                    // renders as if the generic were absent
                                    // entirely (see call/method.rs's
                                    // identical fix for the full rationale).
                                    expected: format!("{original_constraint}"),
                                    actual: format!("{receiver}"),
                                },
                                Severity::Info,
                                span,
                            );
                        }
                    }
                }
            }
            // `@psalm-self-out Type` on a method reached through self::/static::/
            // parent:: retypes the implicit `$this` receiver, mirroring the
            // instance-call-syntax handling in `analyze_method_call`. A plain
            // `Foo::bar()` (not a self-referential call) has no `$this` receiver
            // for this call to have narrowed, so it's left alone.
            if is_self_parent_call {
                if let Some(self_out_raw) = resolved.self_out.clone() {
                    // Mirrors the plain-return-type computation above: `static<T>`
                    // in `@psalm-self-out` needs the same receiver type params
                    // (own template args inferred from this call's arguments,
                    // merged with any `@extends`/`@implements`-declared binding)
                    // or the class's own type argument is erased entirely.
                    let self_out_ty = substitute_static_in_return(
                        ea.db,
                        (*self_out_raw).clone(),
                        &fqcn_arc,
                        &own_type_params,
                    );
                    let self_out_ty = if sig_class_bindings.is_empty() {
                        self_out_ty
                    } else {
                        self_out_ty.substitute_templates(&sig_class_bindings)
                    };
                    let self_out_ty = if !resolved.template_params.is_empty() {
                        let (mut method_bindings, _unchecked) = infer_template_bindings(
                            ea.db,
                            &resolved.template_params,
                            effective_params,
                            &arg_types,
                            &arg_names,
                            Some(resolved.owner_fqcn.as_ref()),
                        );
                        for v in method_bindings.values_mut() {
                            *v = crate::stmt::widen_for_check(v.clone());
                        }
                        self_out_ty.substitute_templates(&method_bindings)
                    } else {
                        self_out_ty
                    };
                    ctx.set_var("this", self_out_ty);
                }
            }
            let mut ret = ret;
            ea.apply_method_call_plugins(
                fqcn_arc.as_ref(),
                owner_fqcn.as_ref(),
                method_name,
                &call.args,
                &arg_types,
                span,
                ctx.self_fqcn.as_deref(),
                &mut ret,
            );
            ea.record_symbol(
                call.method.span,
                ReferenceKind::StaticCall {
                    class: owner_fqcn,
                    method: Arc::from(method_name),
                },
                ret.clone(),
            );
            ret
        } else if crate::db::class_exists(ea.db, &fqcn)
            && !crate::db::has_unknown_ancestor(ea.db, &fqcn)
        {
            let (is_abstract, is_trait) = crate::db::class_kind(ea.db, &fqcn)
                .map(|k| (k.is_abstract, k.is_trait))
                .unwrap_or((false, false));
            // Check for __callStatic in the full inheritance chain (not just direct methods)
            let has_callstatic_magic = crate::db::has_method_in_chain(ea.db, &fqcn, "__callstatic");
            // Suppress when caller guarded with `method_exists(Foo::class, 'method')`
            // (literal class name — keyed by the already-resolved `fqcn`) or
            // `method_exists($cls, 'method')` (dynamic class-string variable).
            let guard_key: Option<Arc<str>> = if call.class.kind.is_name_ref() {
                Some(Arc::from(format!("cls:{fqcn}").as_str()))
            } else {
                extract_expr_guard_key(&call.class, ctx, ea.db, &ea.file)
            };
            let guarded_by_method_exists = ctx.newer_php_guard
                || guard_key.is_some_and(|key| {
                    ctx.method_exists_guards.contains(&(
                        key,
                        Arc::from(crate::util::php_ident_lowercase(method_name)),
                    ))
                });
            // The method didn't resolve, but the class itself is real
            // (`class_exists` above) — scope the posting to it directly
            // rather than the class-agnostic `methname:` bucket. The bare
            // bucket is reserved for genuinely un-nameable dynamic dispatch
            // (`analyze_static_dyn_method_call`'s `dyn:`/mixed-receiver
            // fallback); using it here let an `UndefinedMethod` call on this
            // class collide with an unrelated same-named method anywhere else
            // in the workspace — both a find-references false positive and,
            // on a common name like `__construct`, a bucket-size blowup.
            ea.record_ref(
                Arc::from(format!(
                    "meth:{fqcn}::{}",
                    crate::util::php_ident_lowercase(method_name)
                )),
                call.method.span,
            );
            ea.record_symbol(
                call.method.span,
                ReferenceKind::StaticCall {
                    class: Arc::from(fqcn.as_str()),
                    method: Arc::from(method_name),
                },
                Type::mixed(),
            );
            if is_trait {
                // The call may be satisfied by whichever class ends up consuming
                // this trait — record a per-trait marker so DeadCodeAnalyzer can
                // credit any composing class's own private method of this name
                // as used, instead of only ever seeing the trait's own (failed)
                // resolution attempt. Mirrors the instance-call path in method.rs.
                ea.record_ref(
                    Arc::from(format!("traituse:{fqcn}::{method_name_lower}")),
                    call.method.span,
                );
            }
            // In a trait body, self::/static:: resolve to the consuming class,
            // which may provide the method — not undefined.
            if is_abstract || is_trait || has_callstatic_magic || guarded_by_method_exists {
                Type::mixed()
            } else {
                ea.emit(
                    IssueKind::UndefinedMethod {
                        class: fqcn,
                        method: method_name.to_string(),
                    },
                    Severity::Error,
                    span,
                );
                Type::mixed()
            }
        } else if !crate::db::class_exists(ea.db, &fqcn)
            && !matches!(fqcn.as_str(), "self" | "static" | "parent")
            && !ctx.is_class_guarded(fqcn.as_str())
            && !(ctx.self_fqcn.as_deref() == Some(fqcn.as_str())
                && crate::flow_state::self_is_uncollected(ea.db, ctx))
        {
            // The class itself couldn't be resolved, but `fqcn` is still a
            // concrete name (e.g. an external/vendor FQCN we just have no
            // source for) — scope the posting to it, same reasoning as the
            // known-class-unresolved-method branch above. This is what keeps
            // e.g. `parent::__construct()` through an unresolved external
            // base class from colliding with an unrelated `Foo::__construct`
            // in the bare `methname:__construct` bucket.
            ea.record_ref(
                Arc::from(format!(
                    "meth:{fqcn}::{}",
                    crate::util::php_ident_lowercase(method_name)
                )),
                call.method.span,
            );
            ea.record_symbol(
                call.method.span,
                ReferenceKind::StaticCall {
                    class: Arc::from(fqcn.as_str()),
                    method: Arc::from(method_name),
                },
                Type::mixed(),
            );
            crate::taint::check_untraced_call(ea, ctx, &call.args, span, |_| {
                (
                    format!("{fqcn}::{method_name}()"),
                    format!("class {fqcn} is not defined in the analyzed code"),
                )
            });
            ea.emit(
                IssueKind::UndefinedClass { name: fqcn },
                Severity::Error,
                call.class.span,
            );
            Type::mixed()
        } else {
            // Reached when: the class exists but has an unresolved ancestor
            // (method resolution can't be fully verified), the class doesn't
            // exist but is guarded by a `class_exists()`/`extension_loaded()`
            // check, or `self`/`static`/`parent` itself never resolved to a
            // concrete class (e.g. used outside a class body). Only the last
            // case has no real class name to scope the posting to.
            let key = if matches!(fqcn.as_str(), "self" | "static" | "parent") {
                format!("methname:{}", crate::util::php_ident_lowercase(method_name))
            } else {
                format!(
                    "meth:{fqcn}::{}",
                    crate::util::php_ident_lowercase(method_name)
                )
            };
            ea.record_ref(Arc::from(key), call.method.span);
            if !matches!(fqcn.as_str(), "self" | "static" | "parent")
                && !crate::db::class_exists(ea.db, &fqcn)
            {
                crate::taint::check_untraced_call(ea, ctx, &call.args, span, |_| {
                    (
                        format!("{fqcn}::{method_name}()"),
                        format!("class {fqcn} is not defined in the analyzed code"),
                    )
                });
            }
            if !matches!(fqcn.as_str(), "self" | "static" | "parent") {
                ea.record_symbol(
                    call.method.span,
                    ReferenceKind::StaticCall {
                        class: Arc::from(fqcn.as_str()),
                        method: Arc::from(method_name),
                    },
                    Type::mixed(),
                );
            }
            Type::mixed()
        }
    }

    pub fn analyze_static_dyn_method_call<'a>(
        ea: &mut ExpressionAnalyzer<'a>,
        call: &StaticMethodCallDynamicExpr,
        ctx: &mut FlowState,
    ) -> Type {
        // The called method's name isn't statically known — mark the target
        // class as dynamically accessed so DeadCodeAnalyzer doesn't flag its
        // private members as unused, mirroring the instance-call fallback.
        if let Some(resolved) = call.class.kind.resolve_name_ref(ea.db, &ea.file) {
            let fqcn = resolve_static_class(&resolved, ctx);
            if !matches!(fqcn.as_str(), "self" | "static" | "parent") {
                ea.record_dynamic_member_ref(&fqcn, call.method.span);
            }
        } else {
            let class_ty = ea.analyze(&call.class, ctx);
            ea.record_dynamic_member_access(&class_ty, call.method.span);
        }
        ea.analyze(&call.method, ctx);
        for arg in call.args.iter() {
            let Some(value) = arg.value() else { continue };
            ea.analyze(value, ctx);
            super::consume_arg_assignment(value, ctx);
            if let ExprKind::Variable(name) = &value.kind {
                ctx.invalidate_prop_refined_receiver(name);
            }
        }
        // The called method's name is unknown, so its purity can't be
        // checked — conservatively assume it may mutate `$this` (a
        // self::/static::/parent:: forward) and, when the target class is
        // known, that class's own static properties.
        ctx.invalidate_prop_refined_receiver("this");
        if let Some(resolved) = call.class.kind.resolve_name_ref(ea.db, &ea.file) {
            let fqcn = resolve_static_class(&resolved, ctx);
            ctx.invalidate_prop_refined_receiver(&fqcn);
        }
        Type::mixed()
    }
}

fn resolve_static_class(name: &str, ctx: &FlowState) -> String {
    match crate::util::php_ident_lowercase(name).as_str() {
        "self" => ctx.self_fqcn.as_deref().unwrap_or("self").to_string(),
        "parent" => ctx.parent_fqcn.as_deref().unwrap_or("parent").to_string(),
        "static" => ctx
            .static_fqcn
            .as_deref()
            .unwrap_or(ctx.self_fqcn.as_deref().unwrap_or("static"))
            .to_string(),
        _ => name.to_string(),
    }
}
