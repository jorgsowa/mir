//! `@psalm-assert-if-true`/`@psalm-assert-if-false` docblock-assertion
//! narrowing: applies a callee's declared assertions to the calling flow
//! state for free functions, methods, and static methods.
use crate::ast_ext::ArgExt as _;
use crate::ast_ext::NameResolveExt as _;
use php_ast::owned::ExprKind;

use mir_codebase::definitions::AssertionKind;
use mir_types::{Atomic, Type};

use crate::db::MirDatabase;
use crate::flow_state::FlowState;

use super::arrays::{
    collect_array_access_path, get_shape_path_type, resolve_shape_base_current_type, set_shape_base_narrowed, set_shape_path,
    ShapeBase,
};
use super::core::{
    extract_any_prop_access, extract_chained_prop_access, extract_class_fqcn_from_expr,
    extract_prop_access, extract_static_prop_access, extract_var_name,
    narrow_receiver_non_null_on_prop_match, resolve_prop_current_type,
    resolve_static_prop_current_type,
};
use super::instanceof_core::{filter_out_instanceof_match, filter_out_intersection_match};

pub(super) fn apply_docblock_assertions(
    call: &php_ast::owned::FunctionCallExpr,
    ctx: &mut FlowState,
    is_true: bool,
    db: &dyn MirDatabase,
    file: &str,
    fn_name: &str,
) -> bool {
    let fn_name = fn_name
        .strip_prefix('\\')
        .map(|s| s.to_string())
        .unwrap_or_else(|| fn_name.to_string());
    let fn_active = |name: &str| -> bool {
        let here = crate::db::Fqcn::from_str(db, name);
        crate::db::find_function(db, here).is_some()
    };
    let resolved_fn_name = {
        let qualified = crate::db::resolve_name(db, file, &fn_name);
        if fn_active(qualified.as_str()) {
            qualified
        } else if fn_active(fn_name.as_str()) {
            fn_name.clone()
        } else {
            qualified
        }
    };

    let here = crate::db::Fqcn::from_str(db, resolved_fn_name.as_str());
    let Some(f) = crate::db::find_function(db, here) else {
        return false;
    };
    apply_assertions(
        &f.assertions,
        &f.params,
        &f.template_params,
        &call.args,
        // A free function has no receiver — `$this` in one of its
        // assertions can never resolve to anything real.
        None,
        ctx,
        is_true,
        db,
        file,
    )
}

/// Method-call counterpart of `apply_docblock_assertions` — the callee is
/// already resolved (via `resolve_method_from_db`, shared with both instance
/// and static method-call resolution) instead of looked up by free-function
/// name here. `receiver` is the call's own object/class expression — what
/// `$this` refers to from the assertion's perspective.
pub(super) fn apply_method_docblock_assertions(
    call_args: &[php_ast::owned::Arg],
    receiver: &php_ast::owned::Expr,
    resolved: &crate::call::method::ResolvedMethod,
    ctx: &mut FlowState,
    is_true: bool,
    db: &dyn MirDatabase,
    file: &str,
) -> bool {
    if resolved.assertions.is_empty() {
        return false;
    }
    apply_assertions(
        &resolved.assertions,
        &resolved.params,
        &resolved.template_params,
        call_args,
        Some(receiver),
        ctx,
        is_true,
        db,
        file,
    )
}

/// Shared assertion-application logic for both `@psalm-assert-if-true`/
/// `-if-false` docblock forms, used by both free functions
/// (`apply_docblock_assertions`) and methods/static methods
/// (`apply_method_docblock_assertions`) — narrows whichever argument each
/// matching assertion names to var/prop/static-prop.
#[allow(clippy::too_many_arguments)]
fn apply_assertions(
    assertions: &[mir_codebase::definitions::Assertion],
    params: &[mir_codebase::definitions::DeclaredParam],
    template_params: &[mir_codebase::definitions::TemplateParam],
    call_args: &[php_ast::owned::Arg],
    receiver: Option<&php_ast::owned::Expr>,
    ctx: &mut FlowState,
    is_true: bool,
    db: &dyn MirDatabase,
    file: &str,
) -> bool {
    let expected_kind = if is_true {
        AssertionKind::AssertIfTrue
    } else {
        AssertionKind::AssertIfFalse
    };

    // An assertion type written in terms of the callee's own `@template`s
    // (e.g. `@psalm-assert-if-true T $value` alongside `@param
    // class-string<T> $class`) must resolve T from this call's actual
    // arguments before narrowing — otherwise the variable narrows to the
    // bare, unresolved template atom instead of the concrete type.
    let template_bindings =
        compute_assertion_template_bindings(template_params, params, call_args, ctx, db, file);

    let mut applied = false;
    for assertion in assertions
        .iter()
        .filter(|a| a.kind == expected_kind || (is_true && a.kind == AssertionKind::Assert))
    {
        if apply_one_assertion(
            assertion,
            params,
            call_args,
            receiver,
            ctx,
            template_bindings.as_ref(),
            db,
            file,
        ) {
            applied = true;
        }
    }

    // As in PHPStan, an opposite-branch class assertion also holds negated (`is_wp_error()` false
    // means not `WP_Error`), unless the callee states that branch itself.
    let opposite_kind = if is_true {
        AssertionKind::AssertIfFalse
    } else {
        AssertionKind::AssertIfTrue
    };
    for assertion in assertions.iter().filter(|a| {
        a.kind == opposite_kind
            && !a.negated
            && is_class_only(&a.ty)
            && !assertions.iter().any(|b| {
                b.kind == expected_kind && b.param == a.param && b.param_key == a.param_key
            })
    }) {
        let negated = mir_codebase::definitions::Assertion {
            kind: expected_kind.clone(),
            negated: true,
            ..assertion.clone()
        };
        if apply_one_assertion(
            &negated,
            params,
            call_args,
            receiver,
            ctx,
            template_bindings.as_ref(),
            db,
            file,
        ) {
            applied = true;
        }
    }

    applied
}

fn is_class_only(ty: &Type) -> bool {
    !ty.types.is_empty()
        && ty
            .types
            .iter()
            .all(|a| matches!(a, Atomic::TNamedObject { .. }))
}

/// Apply a single already-selected assertion to its matching argument(s) —
/// the per-assertion body shared between `apply_assertions`'s conditional
/// if-true/if-false narrowing (pre-filtered by kind + branch) and a bare,
/// unconditional `@psalm-assert` statement call (which always applies,
/// regardless of any condition). Handles `assertion.param_key`, variadic
/// params and named arguments for every call kind.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_one_assertion(
    assertion: &mir_codebase::definitions::Assertion,
    params: &[mir_codebase::definitions::DeclaredParam],
    call_args: &[php_ast::owned::Arg],
    receiver: Option<&php_ast::owned::Expr>,
    ctx: &mut FlowState,
    template_bindings: Option<&rustc_hash::FxHashMap<mir_types::Name, Type>>,
    db: &dyn MirDatabase,
    file: &str,
) -> bool {
    // `@psalm-assert Type $this->prop` targets the CALL'S OWN RECEIVER —
    // `$this` in the docblock is written from the method's own
    // perspective, not a declared parameter, so it can never match the
    // by-name lookup below. Scoped to a bare-variable receiver only (the
    // reported shape, `$this->connect()` or `$obj->connect()`) — a
    // receiver that's itself a property chain (`$this->service->connect()`)
    // would need a synthetic 2-hop key, which collides with unrelated
    // unused-variable tracking for that same key; not attempted here.
    if assertion.param_key.is_empty() {
        if let Some(prop_name) = assertion.param.strip_prefix("this->") {
            if !prop_name.contains("->") && !prop_name.contains('[') {
                let Some(obj_key) = receiver.and_then(extract_var_name) else {
                    return false;
                };
                // `$this->method()` narrows the zero-arg call result only while repeated calls
                // are provably equal.
                let method_key = prop_name
                    .strip_suffix("()")
                    .filter(|m| !m.is_empty() && !m.contains(['(', ')', ' ']))
                    .map(super::core::method_call_key);
                if let Some(key) = &method_key {
                    let chain = format!("{obj_key}->{key}");
                    if !super::core::receiver_key_is_stable(ctx, &chain, db) {
                        return false;
                    }
                }
                let prop_name = method_key.as_deref().unwrap_or(prop_name);
                let ty = match template_bindings {
                    Some(b) => assertion.ty.substitute_templates(b),
                    None => assertion.ty.clone(),
                };
                let ty = if assertion.negated {
                    let current = resolve_prop_current_type(ctx, obj_key, prop_name, db, file);
                    negate_assertion_type(&current, &ty, db)
                } else {
                    ty
                };
                let proved_prop_non_null = !ty.is_nullable();
                ctx.set_prop_refined(obj_key, prop_name, ty);
                narrow_receiver_non_null_on_prop_match(ctx, obj_key, proved_prop_non_null);
                return true;
            }
        }
        // `@psalm-assert-if-true Type $this` (bare, no `->`) targets the
        // receiver itself, not a property of it — same "written from the
        // method's own perspective" reasoning as the `this->prop` case
        // above, but narrowing the whole variable (mirrors the plain
        // `extract_var_name` arm further below that narrows an ordinary
        // by-value argument).
        if assertion.param.as_ref() == "this" {
            let Some(obj_key) = receiver.and_then(extract_var_name) else {
                return false;
            };
            let ty = match template_bindings {
                Some(b) => assertion.ty.substitute_templates(b),
                None => assertion.ty.clone(),
            };
            let current = ctx.get_var(obj_key);
            let ty = if assertion.negated {
                negate_assertion_type(&current, &ty, db)
            } else {
                instanceof_assertion_type(&current, &ty, db, &ctx.template_param_names)
                    .unwrap_or_else(|| positive_assertion_type(&current, ty, db))
            };
            ctx.narrow_var(obj_key, ty);
            return true;
        }
    }

    let Some(index) = params.iter().position(|p| p.name == assertion.param) else {
        return false;
    };
    // A literal spread call (`f(...[$x, Foo::class])`) is a single `Arg`
    // whose value is the whole array literal — resolving "the argument for
    // param N" by nth-positional index (`arg_for_param_index`) then picks
    // that WHOLE spread arg for every N, not the individual element
    // expression, so the narrowing target itself is wrong regardless of
    // which param the assertion names. Expand it into one synthetic `Arg`
    // per literal element first, mirroring the same expansion
    // `call/method.rs`/`call/static_call.rs`/`call/function.rs` already do
    // for real argument-type checking.
    let expanded_args: Vec<php_ast::owned::Arg>;
    let call_args: &[php_ast::owned::Arg] =
        if let Some(v) = expand_literal_spread_call_args(call_args) {
            expanded_args = v;
            &expanded_args
        } else {
            call_args
        };
    let mut applied = false;
    // A variadic param's assertion applies to every trailing positional
    // arg it swallows (`assertVariadic(...$values)` asserted over each
    // of `assertVariadic($a, $b, $c)`), not just the first one —
    // `arg_for_param_index` only ever resolves a single positional arg.
    let variadic_args: Vec<&php_ast::owned::Arg>;
    let args_to_check: &[&php_ast::owned::Arg] = if params[index].is_variadic {
        // A spread argument (`f(...$list)`) is a single `Arg` whose value is
        // the WHOLE array, not one of the variadic's scalar elements —
        // narrowing it here as if it were a per-element target would
        // overwrite the array variable's own type with the assertion's
        // per-element type. No per-element narrowing is possible without
        // knowing the spread array's contents, so skip it entirely (safe:
        // this just means the assertion doesn't narrow through a spread
        // call, not a false positive).
        variadic_args = call_args
            .iter()
            .filter(|a| a.name.is_none() && !a.unpack())
            .skip(index)
            .collect();
        &variadic_args
    } else {
        variadic_args = arg_for_param_index(params, call_args, index)
            .into_iter()
            .collect();
        &variadic_args
    };
    for arg in args_to_check {
        // A partial-application placeholder (`?`/`...`) has no expression
        // to narrow on for this assertion — skip it.
        let Some(arg_value) = arg.value() else {
            continue;
        };
        // `@psalm-assert-if-true Type $arr['key']` — the assertion
        // targets a specific key of this parameter, not the whole
        // argument. Build a shape-path target from the argument
        // expression + the asserted key (rather than narrowing the
        // argument's own whole value) and SET that key's type,
        // adding it to the shape if not already present — the
        // array-key-refinement machinery `isset()`/`empty()` already
        // use for NARROWING an existing key, applied here as an
        // ASSIGN instead.
        if !assertion.param_key.is_empty() {
            let path = &assertion.param_key;
            let base = if let Some(name) = extract_var_name(arg_value) {
                Some(ShapeBase::Var(name.to_owned()))
            } else if let Some((obj, prop)) = extract_chained_prop_access(arg_value) {
                // `extract_chained_prop_access` subsumes the bare 1-hop case
                // (identical `(obj, prop)` for `$x->prop`) and additionally
                // covers a 2-hop chain (`$this->a->b`) via a synthetic
                // `"this->a"` key — see its own doc comment.
                Some(ShapeBase::Prop(obj, prop))
            } else {
                extract_static_prop_access(arg_value, ctx, db, file)
                    .map(|(fqcn, prop)| ShapeBase::Static(fqcn, prop))
            };
            if let Some(base) = base {
                let current = resolve_shape_base_current_type(ctx, &base, db, file);
                let ty = match template_bindings {
                    Some(b) => assertion.ty.substitute_templates(b),
                    None => assertion.ty.clone(),
                };
                let ty = if assertion.negated {
                    let current_leaf = get_shape_path_type(&current, path);
                    negate_assertion_type(&current_leaf, &ty, db)
                } else {
                    ty
                };
                let narrowed = set_shape_path(&current, path, &ty);
                set_shape_base_narrowed(ctx, &base, current, narrowed);
                applied = true;
            }
            continue;
        }
        if let Some(var_name) = extract_var_name(arg_value) {
            let ty = match template_bindings {
                Some(b) => assertion.ty.substitute_templates(b),
                None => assertion.ty.clone(),
            };
            let current = ctx.get_var(var_name);
            let ty = if assertion.negated {
                negate_assertion_type(&current, &ty, db)
            } else {
                instanceof_assertion_type(&current, &ty, db, &ctx.template_param_names)
                    .unwrap_or_else(|| positive_assertion_type(&current, ty, db))
            };
            ctx.narrow_var(var_name, ty);
            if !assertion.negated
                && !assertion.ty.types.is_empty()
                && assertion.ty.types.iter().all(Atomic::is_object)
            {
                crate::taint::guard_object(ctx, var_name);
            }
            applied = true;
        } else if let Some((obj, prop)) = extract_chained_prop_access(arg_value) {
            let ty = match template_bindings {
                Some(b) => assertion.ty.substitute_templates(b),
                None => assertion.ty.clone(),
            };
            let current = resolve_prop_current_type(ctx, &obj, &prop, db, file);
            let ty = if assertion.negated {
                negate_assertion_type(&current, &ty, db)
            } else {
                instanceof_assertion_type(&current, &ty, db, &ctx.template_param_names)
                    .unwrap_or_else(|| positive_assertion_type(&current, ty, db))
            };
            // `$obj->prop` on a null `$obj` reads as null, so proving
            // the property itself is non-nullable also proves `$obj`
            // wasn't null.
            let proved_prop_non_null = !ty.is_nullable();
            ctx.set_prop_refined(&obj, &prop, ty);
            narrow_receiver_non_null_on_prop_match(ctx, &obj, proved_prop_non_null);
            applied = true;
        } else if let Some((fqcn, prop)) = extract_static_prop_access(arg_value, ctx, db, file) {
            let ty = match template_bindings {
                Some(b) => assertion.ty.substitute_templates(b),
                None => assertion.ty.clone(),
            };
            let current = resolve_static_prop_current_type(ctx, &fqcn, &prop, db);
            let ty = if assertion.negated {
                negate_assertion_type(&current, &ty, db)
            } else {
                positive_assertion_type(&current, ty, db)
            };
            ctx.set_prop_refined(&fqcn, &prop, ty);
            applied = true;
        } else if let Some((base, path)) = collect_array_access_path(arg_value, ctx, db, file) {
            let ty = match template_bindings {
                Some(b) => assertion.ty.substitute_templates(b),
                None => assertion.ty.clone(),
            };
            let current = resolve_shape_base_current_type(ctx, &base, db, file);
            let leaf = get_shape_path_type(&current, &path);
            let ty = if assertion.negated {
                negate_assertion_type(&leaf, &ty, db)
            } else {
                instanceof_assertion_type(&leaf, &ty, db, &ctx.template_param_names)
                    .unwrap_or_else(|| positive_assertion_type(&leaf, ty, db))
            };
            let narrowed = set_shape_path(&current, &path, &ty);
            set_shape_base_narrowed(ctx, &base, current, narrowed);
            applied = true;
        }
    }
    applied
}

/// Compute the `@template`-resolved bindings for an assertion's callee, the
/// same "resolve T from this call's actual arguments" logic
/// `apply_assertions` needs internally — exposed so a bare, unconditional
/// `@psalm-assert` statement call (which never goes through
/// `apply_assertions` at all, since that dispatch only ever runs for a call
/// used as a boolean CONDITION) can compute the identical bindings before
/// calling `apply_one_assertion` per matching assertion.
pub(crate) fn compute_assertion_template_bindings(
    template_params: &[mir_codebase::definitions::TemplateParam],
    params: &[mir_codebase::definitions::DeclaredParam],
    call_args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    db: &dyn MirDatabase,
    file: &str,
) -> Option<rustc_hash::FxHashMap<mir_types::Name, Type>> {
    if template_params.is_empty() {
        return None;
    }
    let expanded_args: Vec<php_ast::owned::Arg>;
    let call_args: &[php_ast::owned::Arg] =
        if let Some(v) = expand_literal_spread_call_args(call_args) {
            expanded_args = v;
            &expanded_args
        } else {
            call_args
        };
    let arg_types: Vec<Type> = call_args
        .iter()
        .map(|arg| {
            arg.value()
                .map(|v| assertion_arg_type(v, ctx, db, file))
                .unwrap_or_else(Type::mixed)
        })
        .collect();
    let arg_names: Vec<Option<String>> = call_args
        .iter()
        .map(|arg| {
            arg.name
                .as_ref()
                .map(|n| crate::parser::name_to_string_owned(n).into_owned())
        })
        .collect();
    Some(
        crate::generic::infer_template_bindings(
            db,
            template_params,
            params,
            &arg_types,
            &arg_names,
            None,
        )
        .0,
    )
}

/// Resolve a method-call receiver's exact class FQCN for dispatching a
/// `@psalm-assert-if-true`/`-if-false` docblock assertion — only handles a
/// receiver resolved to a single concrete class atom, a `TIntersection`
/// whose parts unambiguously agree on which one declares `method_name`, or a
/// union whose members all inherit it from the same class (a union of
/// UNRELATED classes could resolve the same method name to different
/// signatures, so that case still falls through). Handles a
/// bare-variable receiver (`$v->isInt($p)`), a 1-hop property receiver
/// (`$this->validator->isInt($p)`, a very common real-world shape), a
/// static-property receiver, and — via `resolve_chained_receiver_type` — a
/// deeper property chain, an array-index hop, or a method-call hop
/// (`$h->getValidator()->isInt($p)`). An unresolved receiver no-ops the
/// whole assertion.
pub(crate) fn method_call_receiver_fqcn(
    object: &php_ast::owned::Expr,
    ctx: &FlowState,
    db: &dyn MirDatabase,
    file: &str,
    method_name: &str,
) -> Option<std::sync::Arc<str>> {
    let obj_ty = if let Some(obj_var) = extract_var_name(object) {
        ctx.get_var(obj_var)
    } else if let Some((obj_var, prop)) = extract_any_prop_access(object) {
        // `extract_any_prop_access` also matches a nullsafe (`?->`) receiver,
        // unlike the plain-`->`-only `extract_prop_access` — as the self-out
        // write-back's receiver resolution in `call/method.rs` does. Deliberately
        // 1-hop-only here (not `extract_chained_prop_access`): a 2+-hop
        // receiver must fall through to the `resolve_chained_receiver_type`
        // arm below instead, which resolves its DECLARED type rather than
        // an unpopulated `prop_refined` synthetic-key lookup.
        resolve_prop_current_type(ctx, &obj_var, &prop, db, file)
    } else if let Some((fqcn, prop)) = extract_static_prop_access(object, ctx, db, file) {
        // `self::$validator->isValid($x)` — a static-property receiver is a
        // first-class shape everywhere else in this file (the assertion
        // TARGET side already resolves one), but this receiver-resolution
        // helper only ever tried a bare variable or an instance-property
        // chain, silently no-oping assert-if-true/-false narrowing for it.
        resolve_static_prop_current_type(ctx, &fqcn, &prop, db)
    } else {
        // A 2+-hop property chain (`$this->service->validator->isInt($p)`),
        // an array-index hop, or a method-call hop — none has a
        // `prop_refined` narrowing history keyed the way the 1-hop arm
        // above needs, but the DECLARED type through the chain (the same
        // resolver purity/taint checks already chain-walk with) is enough
        // to resolve which class's method this assertion targets.
        crate::expr::assignment::resolve_chained_receiver_type(object, ctx, db, file)?
    };
    let non_null_atoms: Vec<&Atomic> = obj_ty
        .types
        .iter()
        .filter(|t| !matches!(t, Atomic::TNull))
        .collect();
    match non_null_atoms.as_slice() {
        [Atomic::TNamedObject { fqcn, .. }]
        | [Atomic::TSelf { fqcn }]
        | [Atomic::TStaticObject { fqcn }]
        | [Atomic::TParent { fqcn }] => Some(std::sync::Arc::from(fqcn.as_ref())),
        // `Foo&Bar` — ordinary method-call resolution (`call/method.rs`'s
        // own `TIntersection` arm) already dispatches to whichever part
        // declares the method, so assertion-tag narrowing riding along the
        // same call must resolve the identical FQCN instead of silently
        // no-oping just because no single member atom matched above.
        [Atomic::TIntersection { parts }] => {
            parts
                .iter()
                .flat_map(|p| p.types.iter())
                .find_map(|atomic| match atomic {
                    Atomic::TNamedObject { fqcn, .. } => {
                        let resolved = crate::db::resolve_name(db, file, fqcn.as_ref());
                        let resolved: std::sync::Arc<str> = std::sync::Arc::from(resolved.as_str());
                        crate::db::has_method_in_chain(db, &resolved, method_name)
                            .then_some(resolved)
                    }
                    _ => None,
                })
        }
        // A union whose members all inherit the method from one declaration
        // (`Mapping|ManyToOne` after an earlier narrowing) has one signature.
        atoms if atoms.len() > 1 => {
            let mut owners = atoms.iter().map(|atomic| match atomic {
                Atomic::TNamedObject { fqcn, .. } => crate::db::find_method_in_chain(
                    db,
                    crate::db::Fqcn::from_str(db, fqcn.as_ref()),
                    method_name,
                )
                .map(|(owner, _)| owner),
                _ => None,
            });
            let first = owners.next()??;
            owners
                .all(|owner| owner.as_deref() == Some(first.as_ref()))
                .then_some(first)
        }
        _ => None,
    }
}

/// Resolve a static-method call's class-name expression (`Foo::bar()`,
/// `self::bar()`, `static::bar()`, `parent::bar()`) to a FQCN — the bare-
/// identifier counterpart of `extract_static_prop_access_parts`'s class
/// resolution (that one matches a `StaticPropertyAccess`'s `.class` field;
/// this one matches a `StaticMethodCall`'s). `extract_class_fqcn_from_expr`
/// is the wrong tool here: it resolves `Foo::class`/a string literal, not a
/// bare class-name identifier used directly as a call target.
pub(crate) fn resolve_static_call_class_fqcn(
    class_expr: &php_ast::owned::Expr,
    ctx: &FlowState,
    db: &dyn MirDatabase,
    file: &str,
) -> Option<std::sync::Arc<str>> {
    let resolved = class_expr.kind.resolve_name_ref(db, file)?;
    match resolved.as_str() {
        "self" | "static" => Some(std::sync::Arc::from(
            ctx.self_fqcn.as_deref().or(ctx.static_fqcn.as_deref())?,
        )),
        "parent" => Some(std::sync::Arc::from(ctx.parent_fqcn.as_deref()?)),
        s => Some(std::sync::Arc::from(s)),
    }
}

/// Compute the narrowed type for a positive assertion: an assertion only
/// narrows, so a `current` type strictly within `asserted` (`array<string>`
/// asserted `iterable`) keeps its own, more precise type. Both directions
/// are checked because `mixed` type params match either way: plain `array`
/// asserted `array<string>` still takes the assertion, as does any `current`
/// holding more `mixed` components than `asserted`.
fn positive_assertion_type(current: &Type, asserted: Type, db: &dyn MirDatabase) -> Type {
    let asserted = without_unknown_classes(asserted, db);
    if !current.types.is_empty()
        && !current.is_mixed()
        && crate::subtype::is_subtype(db, current, &asserted)
        && mixed_component_count(current) <= mixed_component_count(&asserted)
        && !crate::subtype::is_subtype(db, &asserted, current)
    {
        current.clone()
    } else {
        asserted
    }
}

/// `current` narrowed as `instanceof` each of `asserted`'s classes would, keeping what's known
/// about it; `None` unless `asserted` is only plain classes and some of `current` matches.
fn instanceof_assertion_type(
    current: &Type,
    asserted: &Type,
    db: &dyn MirDatabase,
    template_param_names: &rustc_hash::FxHashSet<mir_types::Name>,
) -> Option<Type> {
    let asserted = without_unknown_classes(asserted.clone(), db);
    let classes: Vec<&str> = asserted
        .types
        .iter()
        .map(|a| match a {
            Atomic::TNamedObject { fqcn, type_params } if type_params.is_empty() => {
                Some(fqcn.as_ref())
            }
            _ => None,
        })
        .collect::<Option<_>>()?;
    let mut narrowed = Type::empty();
    for class in classes {
        let part = super::instanceof_core::narrow_instanceof_preserving_subtypes(
            current,
            class,
            db,
            template_param_names,
        );
        for atomic in part.types {
            narrowed.add_type(atomic);
        }
    }
    (!narrowed.types.is_empty()).then_some(narrowed)
}

/// `asserted` without classes that don't exist, which no value can be an instance of;
/// unchanged when nothing else would remain.
fn without_unknown_classes(asserted: Type, db: &dyn MirDatabase) -> Type {
    let unknown = |a: &Atomic| matches!(a, Atomic::TNamedObject { fqcn, .. } if !crate::db::class_exists(db, fqcn));
    if !asserted.types.iter().any(unknown) || asserted.types.iter().all(unknown) {
        return asserted;
    }
    let mut known = asserted.clone();
    known.types.retain(|a| !unknown(a));
    known
}

fn mixed_component_count(ty: &Type) -> usize {
    ty.types
        .iter()
        .map(|atomic| match atomic {
            Atomic::TMixed => 1,
            Atomic::TArray { key, value } | Atomic::TNonEmptyArray { key, value } => {
                mixed_component_count(key) + mixed_component_count(value)
            }
            Atomic::TList { value } | Atomic::TNonEmptyList { value } => {
                mixed_component_count(value)
            }
            Atomic::TKeyedArray { properties, .. } => properties
                .values()
                .map(|p| mixed_component_count(&p.ty))
                .sum(),
            _ => 0,
        })
        .sum()
}

/// Compute the narrowed type for a negated assertion (`@psalm-assert !Type
/// $x` — "$x is asserted NOT to be this type"): `current` minus `asserted`
/// for the shapes that can be precisely subtracted — `null`, `false`, and a
/// named class/interface (via the same subclass-aware exclusion a
/// `!($x instanceof C)` guard already uses). A union/intersection target
/// (`!A|B`) subtracts each atom in turn — "$x is not A|B" means neither A
/// nor B — instead of bailing out entirely just because the target has more
/// than one atom. Any atom kind not recognized is left unchanged rather than
/// risk excluding too much.
pub(crate) fn negate_assertion_type(current: &Type, asserted: &Type, db: &dyn MirDatabase) -> Type {
    if current.is_mixed_not_template() {
        return current.clone();
    }
    let mut result = current.clone();
    for atomic in &asserted.types {
        result = match atomic {
            Atomic::TNull => result.remove_null(),
            Atomic::TFalse => result.remove_false(),
            Atomic::TTrue => result.remove_true(),
            Atomic::TNamedObject { fqcn, .. }
            | Atomic::TSelf { fqcn }
            | Atomic::TStaticObject { fqcn }
            | Atomic::TParent { fqcn } => filter_out_instanceof_match(&result, fqcn, db),
            Atomic::TIntersection { parts } => filter_out_intersection_match(&result, parts, db),
            Atomic::TInt => negate_type_fn(result, "is_int", db),
            Atomic::TString => negate_type_fn(result, "is_string", db),
            Atomic::TFloat => negate_type_fn(result, "is_float", db),
            Atomic::TBool => negate_type_fn(result, "is_bool", db),
            Atomic::TObject => negate_type_fn(result, "is_object", db),
            Atomic::TArray { value, .. } if value.is_mixed() => {
                negate_type_fn(result, "is_array", db)
            }
            _ => result,
        };
    }
    result
}

fn negate_type_fn(current: Type, fn_name: &str, db: &dyn MirDatabase) -> Type {
    super::type_fn::type_fn_narrowed(&current, fn_name, db, false).unwrap_or(current)
}

/// Resolve the call argument that actually feeds `params[param_index]`,
/// honoring named-argument reordering: a named argument binds by name
/// wherever it sits textually, so `call_args[param_index]` is only correct
/// when every argument is positional.
fn arg_for_param_index<'a>(
    params: &[mir_codebase::definitions::DeclaredParam],
    call_args: &'a [php_ast::owned::Arg],
    param_index: usize,
) -> Option<&'a php_ast::owned::Arg> {
    let param_name = params.get(param_index)?.name.as_ref();
    if let Some(arg) = call_args.iter().find(|a| {
        a.name
            .as_ref()
            .is_some_and(|n| crate::parser::name_to_string_owned(n) == param_name)
    }) {
        return Some(arg);
    }
    call_args
        .iter()
        .filter(|a| a.name.is_none())
        .nth(param_index)
}

/// If `call_args` is a single spread argument over a literal array
/// (`f(...[$a, $b])`), rewrite it into one synthetic, non-spread `Arg` per
/// element — each wrapping the element's own real expression (so a
/// subsequent narrowing target, e.g. `extract_var_name`, still resolves to
/// the actual `$a`/`$b`, not the outer array). Returns `None` for anything
/// else (no spread, more than one arg, a non-literal spread source, or a
/// keyed/nested-spread/by-ref element), leaving the caller to fall back to
/// the original `call_args` unexpanded.
fn expand_literal_spread_call_args(
    call_args: &[php_ast::owned::Arg],
) -> Option<Vec<php_ast::owned::Arg>> {
    let [sole] = call_args else {
        return None;
    };
    if !sole.unpack() {
        return None;
    }
    let sole_value = sole.value()?;
    let ExprKind::Array(elements) = &sole_value.kind else {
        return None;
    };
    let mut expanded = Vec::with_capacity(elements.len());
    for el in elements.iter() {
        if el.key.is_some() || el.is_spread() || el.is_by_ref() {
            return None;
        }
        expanded.push(php_ast::owned::Arg::new(
            None,
            php_ast::owned::ArgKind::Value(el.value().clone()),
            el.span,
        ));
    }
    Some(expanded)
}

/// Best-effort type of a call argument for inferring `@template` bindings on
/// an assert-if-true/-false narrowing call — not a full expression
/// evaluator, just enough to resolve the common `class-string<T>`/`T
/// $x`-typed guard-function shapes (e.g. `isInstanceOf($value,
/// Foo::class)`). Anything else falls back to `mixed`, which leaves the
/// template unbound rather than mis-bound.
fn assertion_arg_type(
    expr: &php_ast::owned::Expr,
    ctx: &FlowState,
    db: &dyn MirDatabase,
    file: &str,
) -> Type {
    if let Some(var_name) = extract_var_name(expr) {
        return ctx.get_var(var_name);
    }
    if let Some((obj_var, prop)) = extract_prop_access(expr) {
        return resolve_prop_current_type(ctx, &obj_var, &prop, db, file);
    }
    if let Some(fqcn) = extract_class_fqcn_from_expr(
        expr,
        ctx.self_fqcn.as_deref(),
        ctx.static_fqcn.as_deref(),
        ctx.parent_fqcn.as_deref(),
        db,
        file,
    ) {
        return Type::single(Atomic::TClassString(Some(mir_types::Name::from(
            fqcn.as_ref(),
        ))));
    }
    Type::mixed()
}
