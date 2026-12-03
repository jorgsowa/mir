use crate::ast_ext::ArgExt as _;
use crate::ast_ext::ByteStringExt as _;
use crate::ast_ext::FunctionRefExt as _;
use crate::ast_ext::NameRefExt as _;
use php_ast::owned::{ExprKind, FunctionCallExpr};
use php_ast::Span;

use std::sync::Arc;

use mir_codebase::definitions::{Assertion, AssertionKind, DeclaredParam, TemplateParam};
use mir_issues::{IssueKind, Severity};
use mir_types::atomic::FnParam as TypeFnParam;
use mir_types::{Atomic, Name, Type};

use crate::expr::ExpressionAnalyzer;
use crate::flow_state::FlowState;
use crate::generic::{check_template_bounds_with_inheritance, infer_template_bindings};
use crate::symbol::ReferenceKind;
use crate::taint::{reaches_sink, SinkKind};

use super::args::{
    check_args, distinct_spans_for_expansion, expand_sole_spread_arg,
    expr_can_be_passed_by_reference_owned, CheckArgsParams,
};
use super::builtin_purity::{
    arg_dependent_builtin_purity, callback_builtin_call_is_pure, invoked_type_is_impure,
};
use super::callable::extract_callable_params;
use super::CallAnalyzer;

struct ResolvedFn {
    fqn: std::sync::Arc<str>,
    deprecated: Option<std::sync::Arc<str>>,
    params: Vec<DeclaredParam>,
    template_params: Vec<TemplateParam>,
    assertions: Vec<Assertion>,
    return_ty_raw: Type,
    throws: Arc<[Arc<str>]>,
    immediately_invoked_params: Vec<Arc<str>>,
    no_named_arguments: bool,
    no_discard: Option<Arc<str>>,
    is_pure: bool,
    pure_unless_callable_impure: Vec<Arc<str>>,
    /// `@psalm-mutation-free`/`@psalm-external-mutation-free` on a free
    /// function — both forbid mutating an argument (a free function has no
    /// `$this`, so the two collapse to the same "don't touch parameters"
    /// meaning; see `FunctionDef::is_mutation_free`'s own doc comment).
    is_mutation_free: bool,
    taint_sink_params: Vec<(Arc<str>, Arc<str>)>,
    location: Option<mir_types::Location>,
}

/// Weak mode coerces a numeric string to `int|float` for a template bounded by `int|float`.
fn coerce_numeric_strings_to_number_bounds(
    bindings: &mut rustc_hash::FxHashMap<Name, Type>,
    template_params: &[TemplateParam],
) {
    for tp in template_params {
        let is_number_bound = tp.bound.as_ref().is_some_and(|b| {
            b.types
                .iter()
                .all(|a| matches!(a, Atomic::TInt | Atomic::TFloat))
        });
        let Some(inferred) = bindings.get_mut(&tp.name).filter(|_| is_number_bound) else {
            continue;
        };
        let is_numeric_string = |a: &Atomic| match a {
            Atomic::TNumericString => true,
            Atomic::TLiteralString(s) => crate::narrowing::is_numeric_string(s),
            _ => false,
        };
        if !inferred.types.iter().any(is_numeric_string) {
            continue;
        }
        let mut coerced = Type::empty();
        for a in inferred.types.iter() {
            if is_numeric_string(a) {
                coerced.add_type(Atomic::TInt);
                coerced.add_type(Atomic::TFloat);
            } else {
                coerced.add_type(a.clone());
            }
        }
        *inferred = coerced;
    }
}

fn resolve_fn(ea: &ExpressionAnalyzer<'_>, fqn: &str) -> Option<ResolvedFn> {
    let db = ea.db;
    let here = crate::db::Fqcn::from_str(db, fqn);
    if let Some(f) = crate::db::find_function_from(db, &ea.file, here) {
        let param_file = f
            .location
            .as_ref()
            .map(|loc| loc.file.as_ref())
            .unwrap_or(ea.file.as_ref());
        // Inference analyzes the whole declaring file; bundled stub bodies never refine.
        let inferred_return = || {
            (!crate::stubs::is_stub_path(param_file))
                .then(|| crate::db::inferred_function_return_type_from(db, &ea.file, fqn))
                .flatten()
        };
        let return_ty_raw = f
            .return_type
            .clone()
            .map(|native| {
                super::method::native_may_refine_to_literals(&native)
                    .then(inferred_return)
                    .flatten()
                    .filter(|t| super::method::inferred_literals_refine_native(&native, t))
                    .unwrap_or(native)
            })
            .or_else(inferred_return)
            .map(|t| (*t).clone())
            .unwrap_or_else(Type::mixed);
        return Some(ResolvedFn {
            fqn: f.fqn.clone(),
            deprecated: f.deprecated.clone(),
            params: f
                .params
                .iter()
                .cloned()
                .map(|p| crate::util::reconcile_declared_param_docblock_shadow(db, param_file, p))
                .collect(),
            template_params: f.template_params.clone(),
            assertions: f.assertions.clone(),
            return_ty_raw,
            throws: Arc::<[Arc<str>]>::from(f.throws.as_slice()),
            immediately_invoked_params: f.immediately_invoked_params.clone(),
            no_named_arguments: f.no_named_arguments,
            no_discard: f.no_discard.clone(),
            is_pure: f.is_pure,
            pure_unless_callable_impure: f.pure_unless_callable_impure.clone(),
            is_mutation_free: f.is_mutation_free || f.is_external_mutation_free,
            taint_sink_params: f.taint_sink_params.clone(),
            location: f.location.clone(),
        });
    }
    None
}

impl CallAnalyzer {
    pub fn analyze_function_call<'a>(
        ea: &mut ExpressionAnalyzer<'a>,
        call: &FunctionCallExpr,
        ctx: &mut FlowState,
        span: Span,
    ) -> Type {
        let fn_name = match call.name.kind.name_text() {
            Some(name) => name,
            _ => {
                crate::taint::check_callable_target(ea, &call.name, ctx, span);
                crate::security::check_obfuscated_code(ea, &call.name, ctx, span);
                crate::security::check_gadget_dynamic_call(ea, &call.name, ctx, span);
                let callee_ty = ea.analyze(&call.name, ctx);
                crate::taint::check_closure_call_sinks(ea, &call.name, &call.args, ctx, span);

                match literal_function_name(&callee_ty, ctx, &call.name) {
                    Some(name) => std::borrow::Cow::Owned(name),
                    None => {
                        if callee_ty.is_mixed() {
                            ea.emit(IssueKind::MixedFunctionCall, Severity::Info, span);
                        }
                        let runtime_name =
                            !callee_ty.is_empty() && callee_ty.types.iter().all(|t| t.is_string());
                        if callee_ty.is_mixed() || runtime_name {
                            crate::taint::check_untraced_call(ea, ctx, &call.args, span, |ea| {
                                let reason = if runtime_name {
                                    format!(
                                        "the function name in {} is chosen at runtime",
                                        crate::taint::untraced_dynamic_call(ea.source, &call.name)
                                            .trim_end_matches("()")
                                    )
                                } else {
                                    crate::taint::unknown_type_reason(ea, &call.name, ctx)
                                };
                                (
                                    crate::taint::untraced_dynamic_call(ea.source, &call.name),
                                    reason,
                                )
                            });
                        }

                        if ctx.is_in_pure_fn && invoked_type_is_impure(ea, &callee_ty) {
                            let fn_name = match &call.name.kind {
                                ExprKind::Variable(name) => {
                                    format!("${}", name.trim_start_matches('$'))
                                }
                                _ => "{closure}".to_string(),
                            };
                            ea.emit(
                                IssueKind::ImpureFunctionCall { fn_name },
                                Severity::Warning,
                                span,
                            );
                        }

                        // Extract typed params once — used for both pre-marking (before arg
                        // analysis) and output writeback (after the call).
                        let callee_params = typed_params_from_callee(&callee_ty, ea);

                        // `$obj(...)` invoking an object's __invoke() is a real reference to
                        // that method — record it, or find-references/go-to-definition on
                        // __invoke never sees call sites reached only this way (unlike every
                        // other call form, which always records the resolved method).
                        for atomic in &callee_ty.types {
                            if let Atomic::TNamedObject { fqcn, .. } = atomic {
                                if let Some((_, storage)) =
                                    crate::db::find_method_respecting_precedence(
                                        ea.db,
                                        crate::db::Fqcn::from_str(ea.db, fqcn.as_ref()),
                                        "__invoke",
                                    )
                                {
                                    ea.record_ref(
                                        Arc::from(format!(
                                            "meth:{}::{}",
                                            fqcn,
                                            crate::util::php_ident_lowercase(&storage.name)
                                        )),
                                        call.name.span,
                                    );
                                    ea.record_symbol(
                                        call.name.span,
                                        ReferenceKind::MethodCall {
                                            class: Arc::from(fqcn.as_ref()),
                                            method: Arc::from("__invoke"),
                                        },
                                        callee_ty.clone(),
                                    );
                                }
                            }
                        }

                        // Pre-mark by-ref parameter variables as defined BEFORE evaluating
                        // args, so a previously-undefined variable passed to an out-param
                        // (e.g. `$fn($x, $out)` where $out is fresh) is not flagged as
                        // UndefinedVariable when the argument expression is analyzed.
                        if is_bare_closure_type(&callee_ty) {
                            // A declared `Closure` says nothing about which params are by-ref.
                            for value in call.args.iter().filter_map(|a| a.value()) {
                                if let ExprKind::Variable(name) = &value.kind {
                                    let name = name.trim_start_matches('$');
                                    if !ctx.var_is_defined(name) {
                                        ctx.set_var(name, Type::mixed());
                                    }
                                }
                            }
                        } else if let Some((_, ref params, _)) = callee_params {
                            super::premark_byref_arg_vars(params, &call.args, ctx);
                        } else if let Some(f) = literal_named_function(&callee_ty, ea) {
                            super::premark_byref_arg_vars(&f.params, &call.args, ctx);
                        } else if let Some(fns) = literal_named_functions(&callee_ty, ea) {
                            // The call fills the out-param, so its nullable `= null` default is gone.
                            for (i, arg) in call.args.iter().enumerate() {
                                let Some(ExprKind::Variable(name)) = arg.value().map(|v| &v.kind)
                                else {
                                    continue;
                                };
                                let name = name.trim_start_matches('$');
                                if ctx.var_is_defined(name) {
                                    continue;
                                }
                                let mut out = Type::empty();
                                for f in &fns {
                                    let Some(p) = f.params.get(i).filter(|p| p.is_byref) else {
                                        continue;
                                    };
                                    let ty = p
                                        .out_ty
                                        .as_ref()
                                        .or(p.ty.as_ref())
                                        .map(|t| (**t).clone())
                                        .unwrap_or_else(Type::mixed);
                                    out.merge_with(&ty.remove_null());
                                }
                                if !out.is_empty() {
                                    ctx.set_var(name, out);
                                }
                            }
                        }

                        // Collect arg types, spans, names and byref flags for type checking.
                        let mut inner_arg_types: Vec<Type> = Vec::with_capacity(call.args.len());
                        let mut sole_spread_ty: Option<Type> = None;
                        for arg in call.args.iter() {
                            // `None` is a PHP 8.6 partial-application placeholder (`?`/`...`)
                            // — not yet modeled; keep positional slots aligned with `mixed`.
                            let Some(value) = arg.value() else {
                                inner_arg_types.push(Type::mixed());
                                continue;
                            };
                            let ty = ea.analyze_arg(value, ctx);
                            super::consume_arg_assignment(value, ctx);
                            if arg.unpack() {
                                if call.args.len() == 1 {
                                    sole_spread_ty = Some(ty.clone());
                                }
                                inner_arg_types.push(super::unpacked_arg_type(ea, &ty, arg.span));
                            } else {
                                inner_arg_types.push(ty);
                            }
                        }
                        let mut inner_arg_spans: Vec<Span> =
                            call.args.iter().map(|a| a.span).collect();
                        let mut inner_arg_names: Vec<Option<String>> = call
                            .args
                            .iter()
                            .map(|a| {
                                a.name
                                    .as_ref()
                                    .map(|n| crate::parser::name_to_string_owned(n).into_owned())
                            })
                            .collect();
                        let mut inner_arg_byref: Vec<bool> = call
                            .args
                            .iter()
                            .map(|a| a.value().is_some_and(expr_can_be_passed_by_reference_owned))
                            .collect();
                        let mut has_spread = call.args.iter().any(|a| a.unpack());
                        let mut arity_unknown = has_spread;
                        // A sole spread arg over a literal, sequentially-keyed shape can be
                        // expanded into one binding per element so each parameter is checked
                        // individually instead of only the first (see expand_sole_spread_arg).
                        // `arity_unknown` stays true even after expansion — PHP allows
                        // extra/spread positional args, so a concretely-known count still
                        // shouldn't trigger TooFew/TooManyArguments.
                        if let Some(expanded) =
                            sole_spread_ty.and_then(|t| expand_sole_spread_arg(&t))
                        {
                            inner_arg_spans =
                                distinct_spans_for_expansion(inner_arg_spans[0], expanded.len());
                            inner_arg_names = expanded
                                .iter()
                                .map(|(name, _)| name.as_ref().map(|n| n.to_string()))
                                .collect();
                            inner_arg_byref = vec![false; expanded.len()];
                            inner_arg_types = expanded.into_iter().map(|(_, ty)| ty).collect();
                            has_spread = false;
                            arity_unknown = true;
                        }

                        if let Some((ref callee_fn_name, ref params, accepts_surplus)) =
                            callee_params
                        {
                            // Full type + arity checking via check_args.
                            check_args(
                                ea,
                                CheckArgsParams {
                                    fn_name: callee_fn_name,
                                    params,
                                    arg_types: &inner_arg_types,
                                    arg_spans: &inner_arg_spans,
                                    arg_names: &inner_arg_names,
                                    arg_can_be_byref: &inner_arg_byref,
                                    call_span: span,
                                    has_spread,
                                    arity_unknown,
                                    too_many_arity_unknown: accepts_surplus,
                                    template_params: &[],
                                    no_named_arguments: false,
                                    ctx,
                                    args: &call.args,
                                },
                            );
                        } else if let Some(params) = extract_callable_params(&callee_ty, ea) {
                            // Arity-only fallback when full param types are unavailable.
                            // A spread arg (`...$args`) makes the real argument count
                            // unknowable from `call.args.len()` alone — same
                            // `arity_unknown` signal `check_args` above uses to skip
                            // TooFew/TooManyArguments for the exact same reason.
                            let required_count = params
                                .iter()
                                .filter(|p| !p.is_optional && !p.is_variadic)
                                .count();
                            let has_variadic = params.iter().any(|p| p.is_variadic);
                            let max_params = params.len();
                            let actual_count = call.args.len();

                            if arity_unknown {
                                // Skip TooFew/TooManyArguments — can't be checked precisely.
                            } else if actual_count < required_count {
                                ea.emit(
                                    IssueKind::TooFewArguments {
                                        fn_name: "callable".to_string(),
                                        expected: required_count,
                                        actual: actual_count,
                                    },
                                    Severity::Error,
                                    span,
                                );
                            } else if !has_variadic && actual_count > max_params {
                                ea.emit(
                                    IssueKind::TooManyArguments {
                                        fn_name: "callable".to_string(),
                                        expected: max_params,
                                        actual: actual_count,
                                    },
                                    Severity::Error,
                                    span,
                                );
                            }
                        }

                        // Write back output types to by-ref argument variables.
                        if let Some((_, ref params, _)) = callee_params {
                            let args_taint =
                                crate::taint::args_taint(&call.args, ctx, ea.db, &ea.file);
                            for (i, param) in params.iter().enumerate() {
                                if param.is_byref {
                                    let output_ty = param
                                        .out_ty
                                        .as_ref()
                                        .or(param.ty.as_ref())
                                        .map(|t| (**t).clone())
                                        .unwrap_or_else(Type::mixed);
                                    if param.is_variadic {
                                        for arg in call.args.iter().skip(i) {
                                            let Some(value) = arg.value() else { continue };
                                            if let ExprKind::Variable(name) = &value.kind {
                                                let var_name = name.trim_start_matches('$');
                                                ea.check_var_write_purity(
                                                    var_name, ctx, value.span,
                                                );
                                                ctx.set_var(var_name, output_ty.clone());
                                                ctx.set_var_taint(var_name, args_taint);
                                            } else {
                                                ea.check_byref_arg_purity(value, ctx, value.span);
                                            }
                                        }
                                    } else if let Some(value) =
                                        crate::call::resolve_named_arg_type_index(
                                            params, &call.args, i,
                                        )
                                        .and_then(|idx| call.args.get(idx))
                                        .and_then(|arg| arg.value())
                                    {
                                        if let ExprKind::Variable(name) = &value.kind {
                                            let var_name = name.trim_start_matches('$');
                                            ea.check_var_write_purity(var_name, ctx, value.span);
                                            ctx.set_var(var_name, output_ty);
                                            let written = crate::taint::closure_out_taint(
                                                &call.name, i, &call.args, ctx, ea.db, &ea.file,
                                            )
                                            .unwrap_or(args_taint);
                                            ctx.set_var_taint(var_name, written);
                                        } else {
                                            ea.check_byref_arg_purity(value, ctx, value.span);
                                        }
                                    }
                                }
                            }
                        }

                        // Invoking a closure/callable value (`$fn(...)`, `$obj(...)`)
                        // carries no purity metadata to consult — the callee's body
                        // is opaque here, and a bound closure can freely mutate the
                        // `$this` it captured. Conservatively assume it may mutate
                        // `$this` and any object passed as an argument. A `static`
                        // closure has no `$this`. `bindTo()` yields `?Closure`; the null
                        // part cannot be invoked.
                        let callee_non_null = callee_ty.remove_null();
                        let only_static_closures = !callee_non_null.types.is_empty()
                            && callee_non_null
                                .types
                                .iter()
                                .all(|a| matches!(a, Atomic::TClosure { data } if data.is_static));
                        if !only_static_closures {
                            ctx.invalidate_prop_refined_receiver("this");
                        }
                        for arg in call.args.iter() {
                            if let Some(ExprKind::Variable(name)) = arg.value().map(|v| &v.kind) {
                                ctx.invalidate_prop_refined_receiver(name);
                            }
                        }

                        for atomic in &callee_ty.types {
                            match atomic {
                                Atomic::TClosure { data } => return data.return_type.clone(),
                                Atomic::TCallable {
                                    return_type: Some(rt),
                                    ..
                                } => return *rt.clone(),
                                // `$obj(...)` invokes `$obj`'s __invoke() — its declared
                                // return type was never consulted here, so every
                                // invocation-via-object fell through to `mixed` even
                                // when __invoke() has a concrete return type (e.g. a
                                // recursive `return $this(...)` inside __invoke()
                                // itself). Mirrors the __invoke lookup already done
                                // above (for arg-checking/reference recording).
                                //
                                // Excludes the builtin `Closure` class itself: a
                                // structural `TClosure`/`TCallable` atom carrying the
                                // real per-instance signature is handled by the arms
                                // above, but a plain `Closure`-named `TNamedObject`
                                // (the shape a flow-merge can collapse a closure value
                                // into when unioned with another callable-shaped atom)
                                // has no such signature attached — its stub's
                                // `__invoke(...$_)` declares no return type at all, so
                                // resolving it here would short-circuit the loop with
                                // `mixed` before ever reaching a sibling atom (e.g. a
                                // `TCallable { return_type: Some(_) }`) that actually
                                // knows the answer.
                                Atomic::TNamedObject { fqcn, .. }
                                    if !fqcn
                                        .as_ref()
                                        .trim_start_matches('\\')
                                        .eq_ignore_ascii_case("Closure") =>
                                {
                                    let fqcn_arc: Arc<str> = Arc::from(fqcn.as_ref());
                                    if let Some(resolved) = super::method::resolve_method_from_db(
                                        ea.db, &fqcn_arc, "__invoke",
                                    ) {
                                        return resolved.return_ty_raw;
                                    }
                                }
                                Atomic::TKeyedArray { properties, .. } => {
                                    if let Some(ty) = array_callable_return_type(ea, properties) {
                                        return ty;
                                    }
                                }
                                _ => {}
                            }
                        }
                        return Type::mixed();
                    }
                }
            }
        };

        let fn_name: &str = &fn_name;
        if ea.db.is_forbidden_function(fn_name) {
            ea.emit(
                IssueKind::ForbiddenCode {
                    message: format!("Use of {} is forbidden", fn_name),
                },
                Severity::Warning,
                span,
            );
        }
        let resolved_fn_name: String = call
            .name
            .kind
            .function_ref(ea.db, &ea.file)
            .unwrap_or_else(|| crate::ast_ext::FunctionRef::from_text(fn_name))
            .resolve(ea.db, &ea.file)
            .to_string();

        // Resolve once; reused below for by-ref pre-marking and full analysis.
        let resolved = resolve_fn(ea, resolved_fn_name.as_str());

        // A namespaced user function shadowing a builtin name is not that builtin.
        let fn_name_lower = crate::util::php_ident_lowercase(
            resolved
                .as_ref()
                .map_or(fn_name, |r| r.fqn.as_ref())
                .trim_start_matches('\\'),
        );
        // Taint sink check (M19): before evaluating args so we can inspect raw exprs.
        // A named argument is matched by parameter name, so reordering can't hide it.
        let mut sink_values: Vec<(&php_ast::owned::Expr, SinkKind)> = Vec::new();
        let format_text = crate::taint::format_text_args(&fn_name_lower, &call.args);
        for param in crate::taint::builtin_sinks(&fn_name_lower) {
            if param.kind == SinkKind::Html
                && crate::taint::output_stays_out_of_response(&fn_name_lower, &call.args, ctx)
            {
                continue;
            }
            if let (Some(text), SinkKind::Html) = (&format_text, param.kind) {
                sink_values.extend(text.iter().map(|v| (*v, SinkKind::Html)));
                continue;
            }
            if param.kind == SinkKind::Unserialize
                && crate::taint::unserialize_disallows_classes(&call.args, ctx)
            {
                continue;
            }
            if param.kind == SinkKind::Shell
                && fn_name_lower == "proc_open"
                && crate::taint::proc_open_bypasses_shell(&call.args, ctx)
            {
                if let Some(command) = call.args.first().and_then(|a| a.value()) {
                    crate::taint::check_command_arguments(ea, command, ctx, span);
                }
                continue;
            }
            let matches_param = |position: usize, arg: &php_ast::owned::Arg| match &arg.name {
                Some(name) => crate::parser::name_to_string_owned(name) == param.name,
                None => param.index.is_none_or(|index| index == position),
            };
            let mut position = 0;
            for arg in call.args.iter() {
                if param.index.is_none() || matches_param(position, arg) {
                    sink_values.extend(arg.value().into_iter().map(|v| (v, param.kind)));
                }
                if arg.name.is_none() {
                    position += 1;
                }
            }
        }
        crate::taint::check_function_template_render(ea, &fn_name_lower, &call.args, ctx, span);
        if fn_name_lower == "validator" && crate::frameworks::laravel::active(ea.db) {
            if let Some(rules) = crate::taint::validation_rules_arg(&call.args) {
                crate::taint::record_pending_validation(ctx, rules);
            }
        }
        let values = crate::security_value::Values {
            ctx: &*ctx,
            db: ea.db,
            file: &ea.file,
        };
        sink_values.extend(crate::taint::option_sink_values(
            &fn_name_lower,
            &call.args,
            &values,
        ));
        sink_values.extend(crate::taint::framework_function_sink_values(
            ea.db,
            &fn_name_lower,
            &call.args,
            &values,
        ));
        crate::security::check_gadget_sinks(ea, &sink_values, ctx, span);
        let mut reported: Vec<SinkKind> = Vec::new();
        for (value, kind) in sink_values {
            if reported.contains(&kind) {
                continue;
            }
            if kind == SinkKind::File
                && crate::taint::path_confined_to_base(value, ctx, ea.db, &ea.file)
            {
                continue;
            }
            let issue = kind.issue();
            if reaches_sink(
                value,
                kind.taint(),
                &issue,
                ctx,
                ea.db,
                &ea.file,
                ea.taint_summary,
            ) {
                reported.push(kind);
                ea.emit_taint(issue, span, value, kind.taint(), ctx);
            }
        }

        crate::security::check_builtin_call(ea, &fn_name_lower, &call.args, ctx, span);
        if fn_name_lower == "sprintf" {
            crate::security::check_unquoted_sql_format(ea, &call.args, ctx);
        }
        crate::frameworks::wordpress::check_hook_registration(
            ea,
            &fn_name_lower,
            &call.args,
            ctx,
            span,
        );

        if fn_name_lower == "header" {
            if let Some(non_html) = crate::taint::header_sets_non_html(&call.args) {
                ctx.non_html_response = non_html;
            }
            if ctx.redirect_pending.is_none() && crate::security::is_location_header(&call.args) {
                ctx.redirect_pending = Some(span);
            }
        }

        // Pre-mark by-reference parameter variables as defined BEFORE evaluating args
        if let Some(ref resolved) = resolved {
            super::premark_byref_arg_vars(&resolved.params, &call.args, ctx);
        }

        let mut arg_types = super::ARG_TYPES_BUF
            .with(|b| b.borrow_mut().take())
            .unwrap_or_default();
        arg_types.clear();
        let mut sole_spread_ty: Option<Type> = None;
        // A closure literal callback is analyzed after the array args so its
        // params can be seeded from their element types.
        let deferred_callback = super::array_builtins::element_callback_arg_index(
            resolved_fn_name.as_str(),
        )
        .filter(|&i| {
            call.args.iter().all(|a| !a.unpack() && a.name.is_none())
                && call.args.get(i).and_then(|a| a.value()).is_some_and(|v| {
                    matches!(v.kind, ExprKind::Closure(_) | ExprKind::ArrowFunction(_))
                })
        });
        for (arg_index, arg) in call.args.iter().enumerate() {
            let Some(value) = arg.value() else {
                arg_types.push(Type::mixed());
                continue;
            };
            if deferred_callback == Some(arg_index) {
                arg_types.push(Type::mixed());
                continue;
            }
            let param_rebind = resolved
                .as_ref()
                .and_then(|r| super::closure_this_param_rebind(&r.params, arg_index, arg, None));
            let ty = match &param_rebind {
                Some(rebind) => super::analyze_with_scope_override(ea, value, ctx, rebind),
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
        if let Some(i) = deferred_callback {
            if let Some(value) = &call.args[i].value() {
                ea.callback_param_hints = super::array_builtins::element_callback_param_hints(
                    resolved_fn_name.as_str(),
                    &arg_types,
                )
                .map(|hints| {
                    hints
                        .into_iter()
                        .map(|h| h.map(|t| super::callable::resolve_enum_case_refs(&t, ea)))
                        .collect()
                });
                arg_types[i] = ea.analyze_arg(value, ctx);
                ea.callback_param_hints = None;
                super::consume_arg_assignment(value, ctx);
            }
        }

        if fn_name_lower == "ldap_bind" {
            crate::security::check_ldap_bind(ea, &call.args, &arg_types, ctx, span);
        }
        ea.check_deprecated_call_form(&fn_name_lower, &call.args, &arg_types, span);
        let mut arg_spans: Vec<Span> = call.args.iter().map(|a| a.span).collect();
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
        // array_multisort accepts ANY expression for both the sort-key arrays
        // and the trailing SORT_* order/flags scalars bound to its `&...$rest`
        // stub slot — verified empirically against real PHP, no "Only
        // variables should be passed by reference" notice either, unlike
        // sort()/usort() and other by-ref array functions.
        if fn_name.eq_ignore_ascii_case("array_multisort") {
            arg_can_be_byref = vec![true; call.args.len()];
        }
        let mut has_spread = call.args.iter().any(|a| a.unpack());
        let mut arity_unknown = has_spread;
        // A sole spread arg over a literal, sequentially-keyed shape can be
        // expanded into one binding per element so each parameter (and
        // template-binding inference below) is checked individually instead
        // of only the first (see expand_sole_spread_arg). `arity_unknown`
        // stays true even after expansion — PHP allows extra/spread
        // positional args, so a concretely-known count still shouldn't
        // trigger TooFew/TooManyArguments.
        if let Some(expanded) = sole_spread_ty.and_then(|t| expand_sole_spread_arg(&t)) {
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

        // When call_user_func / call_user_func_array is called with a bare string
        // literal as the callable argument, treat that string as a direct FQN
        // reference so the named function is not flagged as dead code.
        // Note: 'helper' always resolves to \helper (global) — no namespace
        // fallback applies to runtime callable strings.
        let mut call_user_func_string_arg = false;
        if matches!(
            resolved_fn_name.as_str(),
            "call_user_func" | "call_user_func_array"
        ) {
            if let Some(value) = call.args.first().and_then(|a| a.value()) {
                if let ExprKind::String(name) = &value.kind {
                    call_user_func_string_arg = true;
                    if let Some((class_name, method_name)) = name.as_str().split_once("::") {
                        // "Class::method" static-callable string — resolve
                        // and record both, or a static method reachable only
                        // this way is falsely flagged UnusedMethod (and its
                        // class UnusedClass).
                        let resolved_class =
                            super::callable::callable_string_class(ctx, class_name);
                        let here = crate::db::Fqcn::from_str(ea.db, &resolved_class);
                        if let Some((owner_fqcn, method)) =
                            crate::db::find_method_in_chain(ea.db, here, method_name)
                        {
                            ea.record_class_ref(&resolved_class, value.span);
                            ea.record_ref(
                                Arc::from(format!(
                                    "meth:{owner_fqcn}::{}",
                                    crate::util::php_ident_lowercase(&method.name)
                                )),
                                value.span,
                            );
                        }
                    } else {
                        // Runtime callable strings always resolve in the global
                        // namespace — no current-namespace fallback applies, unlike a
                        // direct `helper()` call. The function index itself is never
                        // keyed with a leading backslash (see the identical
                        // `strip_prefix` above for `resolved_fn_name`), so a lookup
                        // must strip one here too, not add one — a prepended `\`
                        // makes every lookup key mismatch and silently fail.
                        let fqn = name.as_str().trim_start_matches('\\');
                        let here = crate::db::Fqcn::from_str(ea.db, fqn);
                        let canonical_fqn: Option<Arc<str>> =
                            crate::db::find_function_from(ea.db, &ea.file, here)
                                .map(|f| f.fqn.clone());
                        if let Some(canonical_fqn) = canonical_fqn {
                            ea.record_function_ref(&canonical_fqn, value.span);
                        }
                    }
                }
            }
        }

        if matches!(
            resolved_fn_name.as_str(),
            "get_object_vars" | "serialize" | "var_export"
        ) {
            if let (Some(ty), Some(span)) = (arg_types.first(), arg_spans.first()) {
                ea.record_wholesale_property_read(ty, *span);
            }
        }

        if resolved_fn_name == "constant" {
            if let (Some(ty), Some(span)) = (arg_types.first(), arg_spans.first()) {
                record_constant_fn_ref(ea, ctx, ty, *span);
            }
        }

        // A string-literal class name passed to one of these reflection-like
        // builtins is a real (runtime) reference to that class — record it,
        // or a class checked/reflected on only this way is falsely flagged
        // UnusedClass. `is_a`/`is_subclass_of`/`method_exists` take the class
        // name in a different argument position than `class_exists`'s family.
        // `class_alias`'s original-class argument is a hard requirement (PHP
        // fatals if it doesn't exist), unlike the `*_exists` guards, but it's
        // still just existence + reference recording here — no diagnostic is
        // raised either way, matching how the rest of this table treats a
        // string that fails to resolve to a real class.
        let class_name_arg_index: Option<usize> = match resolved_fn_name
            .to_ascii_lowercase()
            .as_str()
        {
            "class_exists" | "interface_exists" | "trait_exists" | "enum_exists" => Some(0),
            "is_a" | "is_subclass_of" => Some(1),
            "method_exists" => Some(0),
            "class_alias" => Some(0),
            "class_implements" | "class_parents" | "class_uses" | "get_class_methods" => Some(0),
            _ => None,
        };
        if let Some(idx) = class_name_arg_index {
            if let Some(arg) = call.args.get(idx) {
                if let Some(ExprKind::String(name)) = arg.value().map(|v| &v.kind) {
                    let resolved_class = crate::util::runtime_class_name(name.as_str());
                    if crate::db::class_exists(ea.db, resolved_class) {
                        ea.record_class_ref(resolved_class, arg.span);
                    }
                }
            }
        }

        // compact() reads variables by string name at runtime; mark each string-literal arg as read.
        // A non-literal argument (`compact($names)`/`compact(...$names)`) reads an
        // unknowable set of names — reuse the same blanket exemption extract() gets
        // below rather than risk flagging a variable that's actually read this way.
        if fn_name == "compact" {
            for arg in call.args.iter() {
                if let Some(ExprKind::String(name)) = arg.value().map(|v| &v.kind) {
                    ctx.mark_read(mir_types::Name::from(name.as_str()));
                    ctx.mark_consumed(name.as_str());
                } else {
                    ctx.has_dynamic_var_read = true;
                }
            }
        }

        // extract() defines variables whose names are only known at runtime (the
        // keys of the passed array). After such a call, reads of otherwise-unknown
        // variables must not be reported as undefined — the same handling as
        // variable-variables.
        if fn_name.eq_ignore_ascii_case("extract") {
            ctx.has_dynamic_var_def = true;
            // A tainted source array (`extract($_GET)`) means the variables
            // it defines may carry attacker-controlled data too — their
            // names aren't known statically, so mark the WHOLE scope as
            // possibly holding a tainted dynamically-defined variable rather
            // than trying (and failing) to taint a specific name.
            if let Some(value) = call.args.first().and_then(|a| a.value()) {
                let taint = crate::taint::expr_taint(value, ctx, ea.db, &ea.file).concrete();
                if !taint.is_empty() {
                    ctx.has_dynamic_tainted_var_def = true;
                    // Request keys overwrite the script's own variables, such as `$is_admin`.
                    if !crate::taint::extract_keeps_existing_vars(&call.args) {
                        ea.emit_taint(
                            IssueKind::TaintedInput {
                                sink: "extract".to_string(),
                            },
                            span,
                            value,
                            taint,
                            ctx,
                        );
                    }
                }
            }
        }

        if let Some(resolved) = resolved {
            ea.record_function_ref(&resolved.fqn, call.name.span);
            let deprecated = resolved.deprecated;
            let params = resolved.params;
            let template_params = resolved.template_params;
            let return_ty_raw = resolved.return_ty_raw;
            let no_named_arguments = resolved.no_named_arguments;
            let is_pure =
                arg_dependent_builtin_purity(&resolved.fqn, &arg_types).unwrap_or(resolved.is_pure);
            let is_mutation_free = resolved.is_mutation_free;
            let taint_sink_params = resolved.taint_sink_params;

            crate::taint::check_call_sinks(
                ea,
                ctx,
                &params,
                &call.args,
                &arg_types,
                None,
                &taint_sink_params,
                |db, file| {
                    if crate::frameworks::wordpress::handles_upload(db, &fn_name_lower) {
                        return None;
                    }
                    crate::db::function_param_sinks(db, file, &resolved.fqn)
                },
                span,
            );
            crate::taint::check_callback_sinks(ea, &fn_name_lower, &call.args, ctx, span);
            if fn_name_lower == "call_user_func_array" {
                if let Some(args) = call.args.get(1).and_then(|a| a.value()) {
                    crate::taint::check_named_arg_spread(ea, args, ctx, span);
                }
            }

            if ctx.is_in_pure_fn
                && !is_pure
                // A polyfill of a pure built-in is as pure as the built-in.
                && !crate::db::find_stub_function(ea.db, &resolved.fqn).is_some_and(|f| f.is_pure)
                && !callback_builtin_call_is_pure(
                    ea,
                    ctx,
                    &resolved.fqn,
                    &resolved.pure_unless_callable_impure,
                    &params,
                    &call.args,
                )
            {
                ea.emit(
                    IssueKind::ImpureFunctionCall {
                        fn_name: fn_name.rsplit('\\').next().unwrap_or(fn_name).to_string(),
                    },
                    Severity::Warning,
                    span,
                );
            }

            // Same check for @psalm-immutable/@psalm-external-mutation-free,
            // scoped exactly like `new X(...)`'s own identical check in
            // `expr/objects.rs`: an argument reachable from `$this`/a
            // parameter that resolves to an OBJECT atom (not just a plain
            // value read off it) lets a not-provably-safe callee store/
            // mutate that object just as much as calling an impure METHOD
            // on it would.
            if (ctx.is_in_immutable_method || ctx.is_in_external_mutation_free_method)
                && !is_pure
                && !is_mutation_free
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
                    // An immutable argument can't have its state changed by the callee,
                    // whatever that callee's purity.
                    let arg_mutation_risk = crate::expr::assignment::resolve_chained_receiver_type(
                        value, ctx, ea.db, &ea.file,
                    )
                    .is_some_and(|ty| crate::call::arg_object_is_mutable(ea.db, &ty));
                    if arg_mutation_risk {
                        ea.emit(
                            IssueKind::ImpureFunctionCall {
                                fn_name: fn_name.rsplit('\\').next().unwrap_or(fn_name).to_string(),
                            },
                            Severity::Warning,
                            span,
                        );
                        break;
                    }
                }
            }

            // A free function has no receiver, but an object passed as an
            // argument may have its own properties reassigned inside a
            // callee that isn't proven pure — e.g. `save($this)` mutating
            // `$this`. Free functions carry no separate "doesn't mutate its
            // arguments" signal (unlike methods' `@psalm-external-mutation-
            // free`), so `is_pure` is the only safe "touches nothing" check.
            if !is_pure {
                for arg in call.args.iter() {
                    if let Some(ExprKind::Variable(name)) = arg.value().map(|v| &v.kind) {
                        ctx.invalidate_prop_refined_receiver(name);
                    }
                }
            }

            ea.check_no_discard(
                resolved.no_discard.as_deref(),
                || format!("function {}", resolved.fqn),
                span,
            );
            if let Some(msg) = deprecated {
                ea.emit(
                    IssueKind::DeprecatedCall {
                        name: resolved_fn_name.clone(),
                        message: Some(msg).filter(|m| !m.is_empty()),
                    },
                    Severity::Info,
                    span,
                );
            }

            if let Some((used, canonical_str)) =
                crate::fqcn_case_mismatch(&resolved_fn_name, resolved.fqn.as_ref())
            {
                ea.emit(
                    IssueKind::WrongCaseFunction {
                        used,
                        canonical: canonical_str,
                    },
                    Severity::Info,
                    call.name.span,
                );
            }

            check_args(
                ea,
                CheckArgsParams {
                    fn_name,
                    params: &params,
                    arg_types: &arg_types,
                    arg_spans: &arg_spans,
                    arg_names: &arg_names,
                    arg_can_be_byref: &arg_can_be_byref,
                    call_span: span,
                    has_spread,
                    arity_unknown,
                    too_many_arity_unknown: false,
                    template_params: &template_params,
                    no_named_arguments,
                    ctx,
                    args: &call.args,
                },
            );

            // Validate callbacks for built-in PHP functions with special callback requirements.
            // Functions with dynamic or mode-dependent arity use specialized handlers.
            // Functions with a fixed callback arity are declared in callback_max_arity_spec.
            match resolved_fn_name.as_str() {
                "array_map" => {
                    super::array_builtins::check_array_map_callback(ea, ctx, &arg_types, &arg_spans)
                }
                "array_filter" => super::array_builtins::check_array_filter_callback(
                    ea, ctx, &arg_types, &arg_spans,
                ),
                fn_name => {
                    if let Some((cb_idx, max_arity)) =
                        super::callable::callback_max_arity_spec(fn_name)
                    {
                        super::callable::check_max_arity_callback(
                            ea, ctx, fn_name, cb_idx, max_arity, &arg_types, &arg_spans,
                        );
                    }
                }
            }

            let template_bindings = if !template_params.is_empty() {
                let (mut bindings, unchecked) = infer_template_bindings(
                    ea.db,
                    &template_params,
                    &params,
                    &arg_types,
                    &arg_names,
                    None,
                );
                if !ea.strict_types {
                    coerce_numeric_strings_to_number_bounds(&mut bindings, &template_params);
                }
                for (name, inferred, bound) in check_template_bounds_with_inheritance(
                    ea.db,
                    &bindings,
                    &template_params,
                    &unchecked,
                    None,
                ) {
                    let (kind, severity) = crate::generic::template_bound_issue(
                        ea.db,
                        fn_name,
                        &params,
                        name,
                        inferred,
                        &bound,
                        ea.strict_types,
                    );
                    ea.emit(kind, severity, span);
                }
                Some(bindings)
            } else {
                None
            };

            // A by-ref output parameter's written-back value derives from the
            // call's own arguments (e.g. `preg_match`'s `$matches` derives
            // from the tainted subject) — conservatively taint (or clear) it
            // the same "sticky" way `.=`/`??=` already treat their own
            // result, rather than leaving its taint bit untouched from
            // whatever it happened to hold before the call.
            let args_taint = crate::taint::args_taint(&call.args, ctx, ea.db, &ea.file);
            // The program's own function says what it writes through its summary, applied below.
            let summarized = crate::taint::CalleeBody::of(resolved.location.as_ref(), &ea.file)
                == crate::taint::CalleeBody::Summarized;
            // These only move the array's internal pointer; its value is unchanged.
            let moves_pointer_only = resolved_fn_name.eq_ignore_ascii_case("reset")
                || resolved_fn_name.eq_ignore_ascii_case("end");
            for (i, param) in params.iter().enumerate() {
                if param.is_byref && !moves_pointer_only {
                    // Prefer @param-out type if declared; fall back to declared in-type.
                    // Substitute the function's own inferred template bindings so a
                    // generic identity/setter-style helper reports the concrete
                    // argument type, not the raw template atom.
                    let output_ty = param
                        .out_ty
                        .as_ref()
                        .or(param.ty.as_ref())
                        .map(|t| (**t).clone())
                        .unwrap_or_else(Type::mixed);
                    let output_ty = match &template_bindings {
                        Some(bindings) => output_ty.substitute_templates(bindings),
                        None => output_ty,
                    };
                    let output_ty = crate::call::resolve_conditional_return(
                        output_ty,
                        ea.db,
                        template_bindings.as_ref(),
                        |name| {
                            crate::call::conditional_param_type(
                                ea.db, None, &params, &call.args, &arg_types, name,
                            )
                        },
                    );
                    if param.is_variadic {
                        let scanned_text = resolved_fn_name
                            .eq_ignore_ascii_case("sscanf")
                            .then(|| crate::taint::sscanf_text_positions(&call.args))
                            .flatten();
                        for (output, arg) in call.args.iter().skip(i).enumerate() {
                            let Some(value) = arg.value() else { continue };
                            let args_taint = match &scanned_text {
                                Some(text) if !text.contains(&output) => crate::taint::Taint::NONE,
                                _ => args_taint,
                            };
                            if let ExprKind::Variable(name) = &value.kind {
                                let var_name = name.as_ref().trim_start_matches('$');
                                // A plain-variable by-ref argument (`sort($items)`)
                                // mutates it exactly as an explicit write would,
                                // so it gets the same purity check as the
                                // non-variable branch below.
                                ea.check_var_write_purity(var_name, ctx, value.span);
                                ctx.set_var(var_name, output_ty.clone());
                                ctx.set_var_taint(var_name, args_taint);
                            } else {
                                ea.check_byref_arg_purity(value, ctx, value.span);
                                super::widen_byref_property(value, ctx);
                            }
                        }
                    } else if let Some(value) =
                        crate::call::resolve_named_arg_type_index(&params, &call.args, i)
                            .and_then(|idx| call.args.get(idx))
                            .and_then(|arg| arg.value())
                    {
                        if let ExprKind::Variable(name) = &value.kind {
                            let var_name = name.as_ref().trim_start_matches('$');
                            ea.check_var_write_purity(var_name, ctx, value.span);
                            ctx.set_var(var_name, output_ty);
                            if !summarized {
                                ctx.set_var_taint(var_name, args_taint);
                            }
                        } else {
                            ea.check_byref_arg_purity(value, ctx, value.span);
                            super::widen_byref_property(value, ctx);
                            super::write_byref_element(ea, ctx, value, output_ty);
                        }
                    }
                }
            }

            if let (Some(taint), Some(ExprKind::Variable(name))) = (
                crate::taint::walked_array_taint(
                    &resolved_fn_name,
                    &call.args,
                    ctx,
                    ea.db,
                    &ea.file,
                ),
                call.args.first().and_then(|a| a.value()).map(|v| &v.kind),
            ) {
                ctx.set_var_taint(name.as_ref(), taint);
            }

            super::taint_byref_outputs(
                ea,
                ctx,
                &params,
                &call.args,
                None,
                || resolved.location.clone(),
                || crate::db::taint_sources::function_reads_source(ea.db, &ea.file, &resolved.fqn),
                || crate::db::function_taint_summary(ea.db, &ea.file, &resolved.fqn),
            );

            // A bare-statement (unconditional) `@psalm-assert` call —
            // reuses the exact per-assertion body the conditional if-true/
            // if-false dispatch uses (`apply_one_assertion`), which this
            // hand-duplicated loop never did: it never read
            // `assertion.param_key` (an array-key-targeted assertion
            // silently no-oped), never handled a variadic param (only
            // ever resolved a single positional arg via `call.args.get(index)`),
            // and never resolved a named argument.
            for assertion in resolved
                .assertions
                .iter()
                .filter(|a| a.kind == AssertionKind::Assert)
            {
                crate::narrowing::apply_one_assertion(
                    assertion,
                    &params,
                    &call.args,
                    None,
                    ctx,
                    template_bindings.as_ref(),
                    ea.db,
                    &ea.file,
                );
            }

            crate::taint_guard::apply_asserting_helper(
                ctx,
                || resolved.location.clone(),
                (mir_types::Name::new(&resolved.fqn), None),
                &call.args,
                ea.db,
                &ea.file,
            );

            let return_ty = match &template_bindings {
                Some(bindings) => return_ty_raw.substitute_templates(bindings),
                None => return_ty_raw,
            };

            let return_ty = crate::call::resolve_conditional_return(
                return_ty,
                ea.db,
                template_bindings.as_ref(),
                |param_name| {
                    crate::call::conditional_param_type(
                        ea.db, None, &params, &call.args, &arg_types, param_name,
                    )
                },
            );

            let return_ty = if call.args.is_empty() {
                crate::frameworks::laravel::helper_without_arguments(
                    ea.db,
                    &fn_name_lower,
                    &return_ty,
                )
                .unwrap_or(return_ty)
            } else {
                return_ty
            };

            // Built-in array transformers whose stub return type is a generic
            // `array`: refine the element type from the callback / source array
            // so binding sites (e.g. `foreach` over the result) get a usable
            // value type. Falls back to the stub return when inference is unsure.
            let return_ty = match resolved_fn_name.as_str() {
                "array_map" => {
                    let callback_expr = call.args.first().and_then(|a| a.value());
                    super::array_builtins::infer_array_map_return(
                        ea,
                        &arg_types,
                        ctx,
                        callback_expr,
                    )
                    .unwrap_or(return_ty)
                }
                "array_filter" => {
                    let callback_expr = call.args.get(1).and_then(|a| a.value());
                    super::array_builtins::infer_array_filter_return(
                        &arg_types,
                        callback_expr,
                        ea.db,
                        &ea.file,
                    )
                    .unwrap_or(return_ty)
                }
                "array_reduce" => {
                    let callback_expr = call.args.get(1).and_then(|a| a.value());
                    super::array_builtins::infer_array_reduce_return(
                        ea,
                        &arg_types,
                        ctx,
                        callback_expr,
                    )
                    .unwrap_or(return_ty)
                }
                "array_values" => super::array_builtins::infer_array_values_return(&arg_types)
                    .unwrap_or(return_ty),
                "array_merge" => super::array_builtins::infer_array_merge_return(&arg_types)
                    .or_else(|| super::array_builtins::merge_keyed_arrays(&arg_types, true))
                    .unwrap_or(return_ty),
                "array_replace" => super::array_builtins::merge_keyed_arrays(&arg_types, false)
                    .unwrap_or(return_ty),
                // array_fill with a positive count returns a non-empty list.
                "array_fill" => {
                    super::array_builtins::array_fill_return_type(&arg_types).unwrap_or(return_ty)
                }
                // implode/join with a non-empty array of non-empty strings returns non-empty-string.
                "implode" | "join" => super::callable::literal_text_return_type(
                    resolved_fn_name.as_str(),
                    &arg_types,
                    super::callable::implode_return_type(&arg_types).unwrap_or(return_ty),
                ),
                "trim" | "ltrim" | "rtrim" => super::callable::literal_text_return_type(
                    resolved_fn_name.as_str(),
                    &arg_types,
                    return_ty,
                ),
                // str_split with a non-empty string returns a non-empty list<non-empty-string>.
                "str_split" => {
                    super::callable::str_split_return_type(&arg_types).unwrap_or(return_ty)
                }
                // A single PHP_URL_* component is a string (int for PHP_URL_PORT), null when absent.
                "parse_url" => match arg_types.get(1).map(|t| t.types.as_slice()) {
                    Some([Atomic::TLiteralInt(c @ 0..=7)]) => {
                        let mut ty = if *c == 2 { Type::int() } else { Type::string() };
                        ty.add_type(Atomic::TNull);
                        ty.add_type(Atomic::TFalse);
                        ty
                    }
                    _ => return_ty,
                },
                // Property names are always strings, even numeric ones.
                "get_object_vars" => Type::single(Atomic::TArray {
                    key: Box::new(Type::string()),
                    value: Box::new(Type::mixed()),
                }),
                "get_class" => match arg_types.first().map(|t| t.types.as_slice()) {
                    Some([Atomic::TNamedObject { fqcn, .. }]) => {
                        Type::single(Atomic::TClassString(Some(*fqcn)))
                    }
                    _ => Type::single(Atomic::TClassString(None)),
                },
                "get_parent_class" => {
                    Type::from_vec(vec![Atomic::TClassString(None), Atomic::TFalse])
                }
                "strtolower" | "mb_strtolower" | "strtoupper" | "mb_strtoupper" => {
                    super::callable::case_conversion_return_type(
                        fn_name.ends_with("lower"),
                        &arg_types,
                        return_ty,
                    )
                }
                // explode with a non-empty separator always returns non-empty-list<string>.
                "explode" => super::callable::explode_return_type(&arg_types, &return_ty)
                    .unwrap_or(return_ty),
                // array_slice preserves the element type (and list structure when not
                // preserving keys).
                "array_slice" => {
                    super::array_builtins::array_slice_return_type(&arg_types).unwrap_or(return_ty)
                }
                // array_keys of a non-empty array returns a non-empty list (preserving the
                // stub's key type from template resolution).
                "array_keys" => {
                    super::array_builtins::array_keys_return_type(&arg_types, &return_ty)
                }
                // array_reverse preserves the non-emptiness of the source array.
                "array_reverse" => super::array_builtins::array_reverse_return_type(&arg_types)
                    .unwrap_or(return_ty),
                // array_unique preserves key/value types and non-empty status.
                "array_unique" => {
                    super::array_builtins::array_unique_return(&arg_types).unwrap_or(return_ty)
                }
                // array_diff/array_intersect (and their _key/_assoc/u*/uassoc variants)
                // always return a subset of the first argument's own entries, so the
                // result's key/value types are exactly the first argument's.
                "array_diff"
                | "array_diff_key"
                | "array_diff_ukey"
                | "array_udiff"
                | "array_diff_assoc"
                | "array_udiff_assoc"
                | "array_diff_uassoc"
                | "array_udiff_uassoc"
                | "array_intersect"
                | "array_intersect_key"
                | "array_intersect_ukey"
                | "array_uintersect"
                | "array_intersect_assoc"
                | "array_uintersect_assoc"
                | "array_intersect_uassoc"
                | "array_uintersect_uassoc" => {
                    super::array_builtins::array_diff_intersect_like_return_type(&arg_types)
                        .unwrap_or(return_ty)
                }
                // array_combine pairs $keys's values (as keys) with $values's values,
                // positionally; non-empty $keys guarantees a non-empty result.
                "array_combine" => super::array_builtins::array_combine_return_type(&arg_types)
                    .unwrap_or(return_ty),
                // array_merge_recursive: for the all-lists case (no possible int-key
                // collision) it's identical to array_merge; the general string-keyed
                // collision-merging case isn't modeled.
                "array_merge_recursive" => {
                    super::array_builtins::array_merge_recursive_return_type(&arg_types)
                        .unwrap_or(return_ty)
                }
                // array_count_values: keys are the source's distinct int|string values;
                // values are always counts (int<1, max>).
                "array_count_values" => {
                    super::array_builtins::array_count_values_return_type(&arg_types)
                        .unwrap_or(return_ty)
                }
                // array_change_key_case: string keys are case-folded (values untouched);
                // a plain array<K,V>'s key TYPE doesn't change, only shape keys rewrite.
                "array_change_key_case" => {
                    super::array_builtins::array_change_key_case_return_type(&arg_types)
                        .unwrap_or(return_ty)
                }
                // array_splice returns the removed elements; like array_slice's
                // preserve_keys=false path, int keys are always renumbered from 0.
                "array_splice" => {
                    super::array_builtins::array_splice_return_type(&arg_types).unwrap_or(return_ty)
                }
                // array_pad: a pure-list source always renumbers to a fresh list
                // regardless of pad direction; string-keyed sources aren't modeled.
                "array_pad" => {
                    super::array_builtins::array_pad_return_type(&arg_types).unwrap_or(return_ty)
                }
                // array_column: pulls one column out of each row of a single
                // resolvable shape or class.
                "array_column" => {
                    super::array_builtins::array_column_return_type(ea.db, &arg_types)
                }
                // range() always includes `$start`; literal int bounds give non-empty-list<int<min,max>>.
                "range" => super::callable::range_return_type(&arg_types).unwrap_or_else(|| {
                    Type::single(Atomic::TNonEmptyList {
                        value: Box::new(Type::mixed()),
                    })
                }),
                // array_key_first/array_key_last: non-null for non-empty input; int for lists.
                "array_key_first" | "array_key_last" => {
                    super::array_builtins::array_key_first_last_return(&arg_types)
                        .unwrap_or(return_ty)
                }
                // array_pop/array_shift: return value type (not mixed) when source is typed.
                "array_pop" | "array_shift" => {
                    super::array_builtins::array_pop_shift_return(&arg_types).unwrap_or(return_ty)
                }
                // reset/end: return value type (plus false) when source is typed.
                "reset" | "end" => {
                    super::array_builtins::array_reset_end_return(&arg_types).unwrap_or(return_ty)
                }
                // current/next/prev: always value|false — pointer position from
                // prior calls isn't tracked, even for a provably non-empty source.
                "current" | "next" | "prev" => {
                    super::array_builtins::array_current_next_prev_return(&arg_types)
                        .unwrap_or(return_ty)
                }
                // array_rand: narrow by a literal $num — key type alone (omitted/1),
                // or non-empty-list<key_type> for a literal count > 1.
                "array_rand" => {
                    super::array_builtins::array_rand_return_type(&arg_types).unwrap_or(return_ty)
                }
                // compact(): build a shape from each string-literal name's
                // current variable type instead of a generic array.
                "compact" => {
                    super::array_builtins::compact_return_type(ctx, &call.args).unwrap_or(return_ty)
                }
                // Faithful integer-range returns: counts and lengths are
                // non-negative (and counts of non-empty collections are `>= 1`).
                "count" | "sizeof" => {
                    super::callable::count_return_type(&arg_types).unwrap_or(return_ty)
                }
                "strlen" | "mb_strlen" => super::callable::strlen_return_type(&arg_types),
                "abs" => super::callable::abs_return_type(&arg_types).unwrap_or(return_ty),
                "pow" => super::callable::pow_return_type(&arg_types).unwrap_or(return_ty),
                // floor() and ceil() always return a whole-valued float — represent as
                // TIntegralFloat so passing the result to an int param doesn't emit a FP.
                "floor" | "ceil" => Type::single(Atomic::TIntegralFloat),
                // round() without a precision arg (or with precision=0) is also always integral.
                "round" => {
                    let precision_is_integral = arg_types
                        .get(1)
                        .is_none_or(|t| t.types.len() == 1 && t.types[0] == Atomic::TLiteralInt(0));
                    if precision_is_integral {
                        Type::single(Atomic::TIntegralFloat)
                    } else {
                        return_ty
                    }
                }
                "intdiv" => {
                    // intdiv() throws the exact same DivisionByZeroError as `$a / 0` for
                    // a literal-zero divisor — report it the same way BinaryOp::Div does,
                    // rather than only narrowing the return type.
                    if let Some(divisor_ty) = arg_types.get(1) {
                        if crate::expr::operand_is_definitely_zero(divisor_ty) {
                            ea.emit(
                                IssueKind::DivisionByZero {
                                    op: "intdiv".to_string(),
                                },
                                Severity::Error,
                                arg_spans.get(1).copied().unwrap_or(span),
                            );
                        }
                    }
                    super::callable::intdiv_return_type(&arg_types).unwrap_or(return_ty)
                }
                // E_USER_ERROR (256) halts the script.
                "trigger_error" | "user_error"
                    if arg_types.get(1).is_some_and(|t| {
                        t.types.len() == 1 && t.types[0] == Atomic::TLiteralInt(256)
                    }) =>
                {
                    Type::never()
                }
                "min" => super::callable::min_return_type(&arg_types).unwrap_or(return_ty),
                "max" => super::callable::max_return_type(&arg_types).unwrap_or(return_ty),
                "rand" | "mt_rand" | "random_int" => {
                    super::callable::rand_return_type(&arg_types).unwrap_or(return_ty)
                }
                // preg_match returns 1 on match, 0 on no-match, false on error.
                "preg_match" => {
                    let mut ty = Type::single(Atomic::TIntRange {
                        min: Some(0),
                        max: Some(1),
                    });
                    ty.add_type(Atomic::TFalse);
                    ty
                }
                // preg_match_all returns the count of matches (>= 0) or false on error.
                "preg_match_all" => {
                    let mut ty = Type::single(Atomic::TNonNegativeInt);
                    ty.add_type(Atomic::TFalse);
                    ty
                }
                // Case-folding, encoding, and similar string functions that preserve non-emptiness:
                // a non-empty input always produces a non-empty output, and these functions
                // always return string (not string|false).
                "ucfirst"
                | "lcfirst"
                | "ucwords"
                | "mb_convert_case"
                | "mb_convert_kana"
                | "htmlspecialchars"
                | "htmlentities"
                | "html_entity_decode"
                | "htmlspecialchars_decode"
                | "addslashes"
                | "addcslashes"
                | "nl2br"
                | "urlencode"
                | "urldecode"
                | "rawurlencode"
                | "rawurldecode"
                | "base64_encode"
                | "quoted_printable_encode"
                | "quoted_printable_decode"
                | "str_rot13"
                | "str_pad"
                | "chunk_split"
                | "wordwrap" => {
                    super::callable::string_preserve_non_empty(&arg_types).unwrap_or(return_ty)
                }
                // sprintf/vsprintf: non-empty when the format string guarantees it.
                // vsprintf's args are passed as a single array, but the return-type
                // inference only ever looks at arg_types[0] (the format string), so
                // the same helper applies unchanged.
                "sprintf" | "vsprintf" => super::callable::literal_text_return_type(
                    resolved_fn_name.as_str(),
                    &arg_types,
                    super::callable::sprintf_return_type(&arg_types).unwrap_or(return_ty),
                ),
                // number_format() always returns a non-empty string.
                "number_format" => super::callable::number_format_return_type(),
                // str_repeat() with a non-empty string and positive count returns non-empty.
                "str_repeat" => super::callable::literal_text_return_type(
                    resolved_fn_name.as_str(),
                    &arg_types,
                    super::callable::str_repeat_return_type(&arg_types).unwrap_or(return_ty),
                ),
                // array_chunk splits an array into sub-arrays; outer list is non-empty when
                // source is non-empty; chunks are list<T> by default (preserve_keys=false).
                "array_chunk" => {
                    super::array_builtins::array_chunk_return_type(&arg_types).unwrap_or(return_ty)
                }
                // array_fill_keys uses the values of $keys as result keys and $value as each result value.
                "array_fill_keys" => super::array_builtins::array_fill_keys_return_type(&arg_types)
                    .unwrap_or(return_ty),
                // preg_split with default flags always returns at least one part.
                "preg_split" => {
                    super::callable::preg_split_return_type(&arg_types).unwrap_or(return_ty)
                }
                // class_implements/class_parents/class_uses genuinely can't return
                // false once a preceding class_exists()/interface_exists()/etc. guard
                // already proved the argument's class is loaded — the stub's bare
                // `array|false` return only models the "class doesn't exist" case.
                "class_implements" | "class_parents" | "class_uses" => {
                    let arg_value = call.args.first().and_then(|arg| arg.value());
                    // Literal class-name argument (`class_implements(Foo::class)`) —
                    // matches an identical literal already proven loaded via a
                    // preceding `class_exists(Foo::class)` guard.
                    let literal_guarded = arg_value
                        .and_then(|value| {
                            crate::narrowing::extract_class_fqcn_from_expr(
                                value,
                                ctx.self_fqcn.as_deref(),
                                ctx.static_fqcn.as_deref(),
                                ctx.parent_fqcn.as_deref(),
                                ea.db,
                                &ea.file,
                            )
                        })
                        .is_some_and(|fqcn| ctx.is_class_guarded(&fqcn));
                    // Variable/property/static-property argument
                    // (`class_implements($x)`) — matches the same receiver
                    // already proven loaded via a preceding
                    // `class_exists($x)`/`interface_exists($x)`/etc. guard.
                    let expr_guarded = arg_value
                        .and_then(|value| {
                            crate::narrowing::extract_expr_guard_key(value, ctx, ea.db, &ea.file)
                        })
                        .is_some_and(|key| ctx.class_exists_guarded_exprs.contains(&key));
                    if literal_guarded || expr_guarded {
                        return_ty.remove_false()
                    } else {
                        return_ty
                    }
                }
                // getenv: a non-null $name narrows away the all-vars array overload.
                "getenv" => super::callable::getenv_return_type(&arg_types).unwrap_or(return_ty),
                // count_chars: a literal $mode of 3 or 4 always returns string;
                // 0/1/2 always returns array — narrow away the stub's blanket union.
                "count_chars" => super::callable::count_chars_return_type(&arg_types, &return_ty)
                    .unwrap_or(return_ty),
                // array_search: narrow key type from haystack rather than returning string|int|false.
                "array_search" => {
                    super::array_builtins::array_search_return_type(&arg_types).unwrap_or(return_ty)
                }
                // key(): narrow to the array's own key type (plus null) instead of
                // the stub's unrefined int|string|null.
                "key" => {
                    super::array_builtins::array_key_return_type(&arg_types).unwrap_or(return_ty)
                }
                // date/time formatting functions always return non-empty strings.
                "date" | "gmdate" | "date_format" => Type::single(Atomic::TNonEmptyString),
                // Encoding/conversion functions: strip |false from stubs — they only
                // return false on bad input that PHP code never checks for in practice.
                // `falsy_stripped()` keeps a defensive `=== false`/`(string)` guard against
                // that stripped variant from being flagged as impossible/redundant.
                "mb_convert_encoding" => super::callable::string_preserve_non_empty(&arg_types)
                    .or_else(|| super::callable::string_if_string_arg(&arg_types, 0))
                    .map(Type::falsy_stripped)
                    .unwrap_or(return_ty),
                "iconv" => {
                    // iconv($from_encoding, $to_encoding, $str) — $str is arg 2
                    // The stub already omits `false`; flag the result regardless of arg types.
                    super::callable::string_if_string_arg(&arg_types, 2)
                        .unwrap_or(return_ty)
                        .falsy_stripped()
                }
                // PHP 8 removed the failure return (`false`/`null`) of these, but pre-8 code
                // still guards against it; don't flag that guard as impossible.
                "substr" | "mysqli_init" | "fgetcsv" => return_ty.falsy_stripped(),
                // The stub omits the `false` returned without a monotonic clock.
                "hrtime" => return_ty.falsy_stripped(),
                // preg_replace/preg_replace_callback: strip |null when subject is a string.
                // The null case only fires on a regex error, which PHP code rarely handles.
                // `falsy_stripped()` keeps a defensive `=== null`/`(string)` guard against
                // that stripped variant from being flagged as impossible/redundant.
                "preg_replace" | "preg_replace_callback" => {
                    // subject is arg 2
                    super::callable::string_if_string_arg(&arg_types, 2)
                        .map(Type::falsy_stripped)
                        .unwrap_or(return_ty)
                }
                // pathinfo returns an array only when its optional flags argument is
                // omitted or explicitly requests every path component. Any other
                // literal flag selects a single component and therefore returns a
                // string.
                "pathinfo" => {
                    super::callable::pathinfo_return_type(&arg_types).unwrap_or(return_ty)
                }
                // substr_replace: strip |array when $string is a scalar string.
                "substr_replace" => {
                    super::callable::string_if_string_arg(&arg_types, 0).unwrap_or(return_ty)
                }
                // filter_var: map a literal FILTER_VALIDATE_* $filter argument to its
                // real result type instead of the stub's blanket `mixed`.
                "filter_var" => {
                    super::callable::filter_var_return_type(&arg_types).unwrap_or(return_ty)
                }
                // sscanf: the return shape depends on whether output variables are passed.
                "sscanf" if !has_spread => {
                    super::callable::sscanf_return_type(&arg_types, &return_ty).unwrap_or(return_ty)
                }
                "curl_getinfo" => {
                    super::callable::curl_getinfo_return_type(&arg_types).unwrap_or(return_ty)
                }
                _ => return_ty,
            };

            let mut return_ty = return_ty;
            if super::callable::rewrites_string_args(resolved_fn_name.as_str()) {
                return_ty = super::callable::literal_text_return_type(
                    resolved_fn_name.as_str(),
                    &arg_types,
                    return_ty,
                );
            }
            ea.apply_function_call_plugins(
                resolved.fqn.as_ref(),
                &call.args,
                &arg_types,
                span,
                ctx.self_fqcn.as_deref(),
                &mut return_ty,
            );

            // array_push/array_unshift: the by-ref loop above set $arr to the stub's
            // generic `array` type — replace it with the precise post-push type derived
            // from the original array type (arg_types[0]) and the pushed value types.
            if matches!(resolved_fn_name.as_str(), "array_push" | "array_unshift") {
                if let (Some(arr_arg), Some(original_arr)) = (call.args.first(), arg_types.first())
                {
                    if let Some(ExprKind::Variable(name)) = arr_arg.value().map(|v| &v.kind) {
                        let var_name = name.as_ref().trim_start_matches('$');
                        let push_types: Vec<Type> = arg_types.iter().skip(1).cloned().collect();
                        let mut new_type = super::array_builtins::array_push_unshift_byref_type(
                            original_arr,
                            &push_types,
                            ctx.inside_loop,
                        );
                        // A spread argument may unpack to nothing.
                        if call.args.iter().skip(1).any(|a| a.unpack()) {
                            new_type.merge_with(original_arr);
                        }
                        ctx.set_var(var_name, new_type);
                    }
                }
            }

            // The handle variable passed to fclose() is closed from here on.
            if matches!(resolved_fn_name.as_str(), "fclose" | "pclose" | "closedir") {
                if let Some(ExprKind::Variable(name)) =
                    call.args.first().and_then(|a| a.value()).map(|v| &v.kind)
                {
                    let var_name = name.as_ref().trim_start_matches('$');
                    if let Some(handle) = arg_types.first().filter(|t| {
                        t.contains(|a| matches!(a, Atomic::TResource | Atomic::TOpenResource))
                    }) {
                        let mut closed = Type::empty();
                        for a in &handle.types {
                            closed.add_type(match a {
                                Atomic::TResource | Atomic::TOpenResource => {
                                    Atomic::TClosedResource
                                }
                                other => other.clone(),
                            });
                        }
                        ctx.set_var(var_name, closed);
                    }
                }
            }

            // Sort functions (and array_walk/array_walk_recursive, which mutate
            // values in place without adding/removing/reordering keys, and the
            // internal-pointer functions, which change nothing): the by-ref loop
            // above set $arr to the stub's generic type; restore the original
            // type. Re-indexing sorts also convert to a list.
            {
                let reindex = matches!(
                    resolved_fn_name.as_str(),
                    "sort" | "rsort" | "usort" | "shuffle"
                );
                let preserve = matches!(
                    resolved_fn_name.as_str(),
                    "asort"
                        | "arsort"
                        | "ksort"
                        | "krsort"
                        | "uasort"
                        | "uksort"
                        | "natsort"
                        | "natcasesort"
                        | "array_walk"
                        | "array_walk_recursive"
                        | "reset"
                        | "end"
                        | "next"
                        | "prev"
                );
                if reindex || preserve {
                    if let (Some(arr_arg), Some(original_arr)) =
                        (call.args.first(), arg_types.first())
                    {
                        if let Some(ExprKind::Variable(name)) = arr_arg.value().map(|v| &v.kind) {
                            let var_name = name.as_ref().trim_start_matches('$');
                            let new_type =
                                super::array_builtins::sort_byref_type(original_arr, reindex);
                            ctx.set_var(var_name, new_type);
                        }
                    }
                }
            }

            // preg_match / preg_match_all: the by-ref loop above wrote the stub's
            // generic `string[]` to `$matches`. Override with the flag-aware type:
            // no PREG_OFFSET_CAPTURE → list<string>; with it → list<array{0:string,1:int}>.
            // preg_match_all wraps one more list level.
            if matches!(resolved_fn_name.as_str(), "preg_match" | "preg_match_all") {
                if let Some(matches_arg) = call.args.get(2) {
                    if let Some(ExprKind::Variable(name)) = matches_arg.value().map(|v| &v.kind) {
                        let var_name = name.as_ref().trim_start_matches('$');
                        let flags: i64 = arg_types
                            .get(3)
                            .and_then(|t| {
                                t.types.iter().find_map(|a| {
                                    if let Atomic::TLiteralInt(v) = a {
                                        Some(*v)
                                    } else {
                                        None
                                    }
                                })
                            })
                            .unwrap_or(0);
                        let new_type = if resolved_fn_name.as_str() == "preg_match" {
                            let pattern = match arg_types.first().map(|t| t.types.as_slice()) {
                                Some([Atomic::TLiteralString(p)]) => Some(p.as_ref()),
                                _ => None,
                            };
                            super::callable::preg_match_matches_type(flags, pattern)
                        } else {
                            super::callable::preg_match_all_matches_type(flags)
                        };
                        ctx.set_var(var_name, new_type);
                    }
                }
            }

            super::ARG_TYPES_BUF.with(|b| {
                let mut g = b.borrow_mut();
                if g.as_ref().map_or(0, |v| v.capacity()) < arg_types.capacity() {
                    *g = Some(arg_types);
                }
            });

            // Check inter-procedural throws: if callee declares @throws, check if caller covers them.
            // Unchecked exceptions (RuntimeException / LogicException descendants) are skipped by
            // PHP convention — see [`is_unchecked_exception`].
            super::check_callee_throws(ea, ctx, &resolved.throws, span, false);
            super::check_immediately_invoked_closure_throws(
                ea,
                ctx,
                &params,
                &resolved.immediately_invoked_params,
                &call.args,
                span,
            );

            // At file scope a callee's `global $x` is this scope's `$x`, so its `@global` defines it.
            if ctx.current_function_fqn.is_none()
                && ctx.self_fqcn.is_none()
                && ctx.current_method_name.is_none()
                && !ctx.summarizes_closure
            {
                let here = crate::db::Fqcn::from_str(ea.db, &resolved.fqn);
                if let Some(def) = crate::db::find_function_from(ea.db, &ea.file, here) {
                    for (name, ty) in def.globals.iter() {
                        if !ctx.var_is_defined(name) {
                            ctx.set_var(name, ty.clone());
                        }
                    }
                }
            }

            ea.record_symbol(
                call.name.span,
                ReferenceKind::FunctionCall(resolved.fqn.clone()),
                return_ty.clone(),
            );
            return return_ty;
        }

        if report_undefined_function(
            ea,
            fn_name,
            &resolved_fn_name,
            ctx,
            span,
            call_user_func_string_arg,
        ) {
            crate::taint::check_untraced_call(ea, ctx, &call.args, span, |_| {
                (
                    format!("{fn_name}()"),
                    format!("{fn_name}() is not defined in the analyzed code"),
                )
            });
        }
        Type::mixed()
    }
}

/// `UndefinedFunction` for `fn_name`, unless it is a builtin missing from a
/// lazy stub load or the call is guarded by `function_exists()`. False for such a builtin.
pub(crate) fn report_undefined_function(
    ea: &mut ExpressionAnalyzer<'_>,
    fn_name: &str,
    resolved_fn_name: &str,
    ctx: &FlowState,
    span: Span,
    call_user_func_string_arg: bool,
) -> bool {
    // Soft-fallback: if the build-time stub index recognises this name as
    // a PHP built-in, the codebase miss is a stub-loading race rather
    // than user error — the auto-discovery scanner missed it, the
    // session is in essentials-only mode without auto-discovery, or the
    // analyzer is mid-ingest. Suppressing the diagnostic avoids a class
    // of false positives that would otherwise plague consumers running
    // the lazy-stub setup. However, don't suppress if the function is
    // version-filtered (e.g. @removed in the target version) — it should
    // be reported as undefined.
    if let Some(stub_path) = crate::stubs::stub_path_for_function(fn_name) {
        if let Some(stub_src) = crate::stubs::stub_content_for_path(stub_path) {
            // Parse the stub to check if this function is version-compatible.
            if let Some(docblock_text) = extract_function_docblock(stub_src, fn_name) {
                let doc = crate::parser::DocblockParser::parse(docblock_text);
                // Check if the function is available in the current PHP version.
                if ea
                    .php_version
                    .includes_symbol(doc.since.as_deref(), doc.removed.as_deref())
                {
                    return false;
                }
            } else {
                // No docblock found; assume the function is available (conservative).
                return false;
            }
        }
    }
    // Don't emit UndefinedFunction if call_user_func/call_user_func_array with string arg
    // - string args are runtime callable names that may not exist at compile time
    // Also skip when guarded by `function_exists('fn')` (PHP function names
    // are case-insensitive). The short name is matched too, since a bare
    // call in a namespace falls back to the global function the guard names.
    let short_fn = fn_name.rsplit('\\').next().unwrap_or(fn_name);
    let guarded = ctx.newer_php_guard
        || ctx
            .function_exists_guards
            .iter()
            .any(|g| g.eq_ignore_ascii_case(fn_name) || g.eq_ignore_ascii_case(short_fn));
    if !call_user_func_string_arg && !guarded {
        let is_relative = fn_name
            .get(..10)
            .is_some_and(|p| p.eq_ignore_ascii_case("namespace\\"));
        ea.emit(
            IssueKind::UndefinedFunction {
                name: if is_relative {
                    resolved_fn_name.to_string()
                } else {
                    fn_name.to_string()
                },
            },
            Severity::Error,
            span,
        );
    }
    true
}

/// Extract the docblock for a function from PHP stub source code.
/// Returns the docblock text (without /** */ delimiters) if found.
fn extract_function_docblock<'a>(src: &'a str, fn_name: &str) -> Option<&'a str> {
    // Simple extraction: find /** ... */ followed by function declaration.
    let fn_pattern = format!("function {fn_name}");
    extract_docblock_before(src, &fn_pattern)
}

/// Extract the docblock for a class from PHP stub source code.
/// Returns the docblock text (without /** */ delimiters) if found.
pub(crate) fn extract_class_docblock<'a>(src: &'a str, class_name: &str) -> Option<&'a str> {
    // Handle both class and interface declarations.
    // Extract the short name (after last backslash if present).
    let short_name = class_name.split('\\').next_back().unwrap_or(class_name);

    // Try case-insensitive matching for "class" declarations.
    let class_pattern_lower = format!("class {}", crate::util::php_ident_lowercase(short_name));
    if let Some(docblock) = extract_docblock_case_insensitive(src, &class_pattern_lower) {
        return Some(docblock);
    }

    // Try case-insensitive matching for "interface" declarations.
    let interface_pattern_lower =
        format!("interface {}", crate::util::php_ident_lowercase(short_name));
    extract_docblock_case_insensitive(src, &interface_pattern_lower)
}

/// Generic docblock extraction: find /** ... */ before a pattern (case-sensitive).
fn extract_docblock_before<'a>(src: &'a str, pattern: &str) -> Option<&'a str> {
    if let Some(pos) = src.find(pattern) {
        extract_docblock_at_position(src, pos)
    } else {
        None
    }
}

/// Case-insensitive docblock extraction: find /** ... */ before a pattern.
fn extract_docblock_case_insensitive<'a>(src: &'a str, pattern: &str) -> Option<&'a str> {
    let src_lower = src.to_lowercase();
    if let Some(pos) = src_lower.find(pattern) {
        extract_docblock_at_position(src, pos)
    } else {
        None
    }
}

/// Convert `mir_types::atomic::FnParam` (from TClosure) to `mir_codebase::definitions::DeclaredParam`
/// so they can be passed to `check_args`.
fn type_param_to_storage_param(p: &TypeFnParam) -> DeclaredParam {
    DeclaredParam {
        closure_this: None,
        name: p.name,
        ty: p.ty.as_ref().map(|t| Arc::new(t.to_union())),
        out_ty: p.out_ty.as_ref().map(|t| Arc::new(t.to_union())),
        doc_type_raw: None,
        doc_type_file: None,
        has_default: p.default.is_some(),
        default_text: None,
        is_variadic: p.is_variadic,
        is_byref: p.is_byref,
        is_optional: p.is_optional,
    }
}

/// Try to extract a callable name and full typed params from a callee type union.
/// Returns `Some((name, params))` for:
/// - `TClosure` — name is `"{closure}"`, params from the closure's param list
/// - `TNamedObject` with `__invoke` method — name is `"Fqcn::__invoke"`, params from DB
///
/// Returns `None` if the union contains a bare `TCallable { params: None }` (unknown arity),
/// same guard as `extract_callable_params`.
/// Plain function name held by a single literal-string callee, when `$fn(...)`
/// can be analyzed like a direct call. `Class::method` strings and callees
/// proven by `function_exists($fn)` are left to the dynamic path.
fn literal_function_name(
    callee_ty: &Type,
    ctx: &FlowState,
    callee_expr: &php_ast::owned::Expr,
) -> Option<String> {
    let [Atomic::TLiteralString(name)] = callee_ty.types.as_slice() else {
        return None;
    };
    let name = name.trim_start_matches('\\');
    let is_plain_name = !name.is_empty()
        && name
            .split('\\')
            .all(|seg| !seg.is_empty() && seg.chars().all(|c| c.is_alphanumeric() || c == '_'));
    if !is_plain_name {
        return None;
    }
    if let ExprKind::Variable(var) = &callee_expr.kind {
        let guard = format!("${}", var.trim_start_matches('$'));
        if ctx.function_exists_guards.contains(guard.as_str()) {
            return None;
        }
    }
    Some(name.to_string())
}

/// Function named by a single literal-string callee (`$fn = 'preg_match'; $fn(...)`).
fn literal_named_function(
    callee_ty: &Type,
    ea: &ExpressionAnalyzer<'_>,
) -> Option<Arc<mir_codebase::definitions::FunctionDef>> {
    let [Atomic::TLiteralString(name)] = callee_ty.types.as_slice() else {
        return None;
    };
    let fqn = name.trim_start_matches('\\');
    crate::db::find_function_from(ea.db, &ea.file, crate::db::Fqcn::from_str(ea.db, fqn))
}

/// `Closure` / `?Closure` without a known signature.
fn is_bare_closure_type(ty: &Type) -> bool {
    let non_null = ty.remove_null();
    !non_null.types.is_empty()
        && non_null.types.iter().all(|a| {
            matches!(a, Atomic::TNamedObject { fqcn, .. }
                if fqcn.as_ref().trim_start_matches('\\').eq_ignore_ascii_case("Closure"))
        })
}

/// Every function a union of literal function names (`'preg_match'|'preg_match_all'`) may call.
fn literal_named_functions(
    callee_ty: &Type,
    ea: &ExpressionAnalyzer<'_>,
) -> Option<Vec<Arc<mir_codebase::definitions::FunctionDef>>> {
    if callee_ty.types.len() < 2 {
        return None;
    }
    callee_ty
        .types
        .iter()
        .map(|a| match a {
            Atomic::TLiteralString(name) => crate::db::find_function_from(
                ea.db,
                &ea.file,
                crate::db::Fqcn::from_str(ea.db, name.trim_start_matches('\\')),
            ),
            _ => None,
        })
        .collect()
}

/// The third element is whether surplus arguments are silently accepted (a closure literal).
fn typed_params_from_callee(
    union: &Type,
    ea: &ExpressionAnalyzer<'_>,
) -> Option<(String, Vec<DeclaredParam>, bool)> {
    // Bare callable with unknown arity — we cannot determine params statically.
    if union
        .types
        .iter()
        .any(|a| matches!(a, Atomic::TCallable { params: None, .. }))
    {
        return None;
    }

    for atomic in &union.types {
        match atomic {
            Atomic::TClosure { data } => {
                let storage_params = data
                    .params
                    .iter()
                    .map(type_param_to_storage_param)
                    .collect();
                return Some((
                    "{closure}".to_string(),
                    storage_params,
                    !data.rejects_surplus_args,
                ));
            }
            Atomic::TCallable {
                params: Some(params),
                ..
            } => {
                let storage_params = params.iter().map(type_param_to_storage_param).collect();
                return Some(("callable".to_string(), storage_params, false));
            }
            Atomic::TNamedObject { fqcn, .. } => {
                if let Some((_, storage)) = crate::db::find_method_respecting_precedence(
                    ea.db,
                    crate::db::Fqcn::from_str(ea.db, fqcn.as_ref()),
                    "__invoke",
                ) {
                    let fn_name = format!("{}::__invoke", fqcn);
                    return Some((fn_name, storage.params.to_vec(), false));
                }
            }
            _ => {}
        }
    }
    None
}

/// Extract docblock before a given byte position in the source.
fn extract_docblock_at_position(src: &str, pos: usize) -> Option<&str> {
    // Look back for /** from the position.
    if let Some(doc_start_pos) = src[..pos].rfind("/**") {
        if let Some(doc_end_pos) = src[doc_start_pos..].find("*/") {
            let end_abs = doc_start_pos + doc_end_pos;
            let docblock_raw = &src[doc_start_pos + 3..end_abs];
            return Some(docblock_raw);
        }
    }
    None
}

/// `constant('Foo::BAR')` reads `Foo::BAR`; a computed name inside a class may
/// read any of that class's constants.
fn record_constant_fn_ref(
    ea: &mut ExpressionAnalyzer<'_>,
    ctx: &FlowState,
    name_ty: &mir_types::Type,
    span: php_ast::Span,
) {
    let mut all_literal = !name_ty.types.is_empty();
    for atomic in &name_ty.types {
        let mir_types::Atomic::TLiteralString(name) = atomic else {
            all_literal = false;
            continue;
        };
        let Some((class, constant)) = name.as_ref().split_once("::") else {
            continue;
        };
        let class = super::callable::callable_string_class(ctx, class);
        let here = crate::db::Fqcn::from_str(ea.db, &class);
        if let Some((owner, _)) = crate::db::find_class_constant_in_chain(ea.db, here, constant) {
            ea.record_class_ref(&class, span);
            ea.record_ref(Arc::from(format!("cnst:{owner}::{constant}")), span);
        }
    }
    if !all_literal {
        if let Some(fqcn) = ctx.self_fqcn.clone() {
            ea.record_dynamic_constant_ref(&fqcn, span);
        }
    }
}

/// Return type of invoking `[$object, 'method']` or `[Foo::class, 'method']`.
fn array_callable_return_type(
    ea: &ExpressionAnalyzer<'_>,
    properties: &mir_types::atomic::KeyedProperties,
) -> Option<Type> {
    use mir_types::atomic::ArrayKey;
    if properties.len() != 2 {
        return None;
    }
    let [target] = properties.get(&ArrayKey::Int(0))?.ty.types.as_slice() else {
        return None;
    };
    let [Atomic::TLiteralString(method)] = properties.get(&ArrayKey::Int(1))?.ty.types.as_slice()
    else {
        return None;
    };
    let (fqcn, type_params): (Arc<str>, &[Type]) = match target {
        Atomic::TNamedObject { fqcn, type_params } => (Arc::from(fqcn.as_ref()), type_params),
        Atomic::TClassString(Some(fqcn)) => (Arc::from(fqcn.as_ref()), &[]),
        _ => return None,
    };
    // `[Foo::class, 'parent::m']` names a method relative to another class.
    if method.contains("::") {
        return None;
    }
    let method_lower = crate::util::php_ident_lowercase(method);
    let resolved = super::method::resolve_method_from_db(ea.db, &fqcn, &method_lower)?;
    Some(super::args::substitute_static_in_return(
        ea.db,
        resolved.return_ty_raw,
        &fqcn,
        type_params,
    ))
}
