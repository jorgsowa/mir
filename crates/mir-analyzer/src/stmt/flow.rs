use super::return_type::{
    declared_return_has_template, named_object_return_compatible, return_arrays_compatible,
    scalar_return_coercion_ok,
};
/// Flow-control statement handlers extracted from `analyze_stmt`.
///
/// Each method corresponds to one match arm in the parent `analyze_stmt`.
use super::StatementsAnalyzer;

/// Returns true when `actual` does not satisfy `declared` and an InvalidReturnType
/// diagnostic should fire.  Combines scalar structural checks (fast path for primitives)
/// with codebase-aware named-object and array checks.
///
/// Shared with arrow-function return checking (`expr/closures.rs`) — an arrow
/// function's `=> expr` is exactly one implicit `return expr;`.
pub(crate) fn return_type_is_invalid(
    actual: &Type,
    declared: &Type,
    strict_types: bool,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> bool {
    let declared = &*crate::subtype::canonical_enum_cases(db, declared);
    let actual = &*crate::subtype::canonical_enum_cases(db, actual);
    if projected_template_return_compatible(actual, declared) {
        return false;
    }
    if shape_value_is_invalid(actual, declared, db, file) {
        return true;
    }
    // Fast path: scalar actual is already a structural subtype of declared.
    if actual.is_subtype_structural(declared) {
        return false;
    }
    if declared.is_mixed() || actual.is_mixed() {
        return false;
    }
    if crate::subtype::callable_refinement_parts(declared).is_some() {
        return !crate::subtype::is_subtype(db, actual, declared);
    }
    if named_object_return_compatible(actual, declared, db, file) {
        return false;
    }
    // Also check without null (handles `null|T` where T implements declared).
    // Guard: if actual is purely null, remove_null() is empty and would
    // vacuously return true, incorrectly suppressing the error.
    if !actual.remove_null().is_empty()
        && named_object_return_compatible(&actual.remove_null(), declared, db, file)
    {
        return false;
    }
    if declared_return_has_template(declared, db) || declared_return_has_template(actual, db) {
        // (G1) Template inference at the return site: erase template params to
        // their declared bounds, then re-check. If erasure yields fully-resolvable
        // types (no bare templates, interfaces, or unknown classes remain), trust
        // the comparison and recurse; a value that is not even a subtype of the
        // bound is a real `InvalidReturnType`. Otherwise (an interface or unknown
        // class survives erasure — implementations may satisfy it in ways we don't
        // track) keep the conservative suppression.
        let erased_declared = super::return_type::erase_templates_to_bounds(declared);
        let erased_actual = super::return_type::erase_templates_to_bounds(actual);
        // Only trust the strict comparison for plain object/scalar types. Generic
        // and collection returns (`Result<list<L>>`, `non-empty-list<T>`) erase to
        // forms whose element-inference / empty-array special cases live outside
        // this check, so they keep the conservative suppression.
        if super::return_type::is_plain_checkable(&erased_declared)
            && super::return_type::is_plain_checkable(&erased_actual)
            && !declared_return_has_template(&erased_declared, db)
            && !declared_return_has_template(&erased_actual, db)
        {
            return return_type_is_invalid(
                &erased_actual,
                &erased_declared,
                strict_types,
                db,
                file,
            );
        }
        return false;
    }
    if return_arrays_compatible(actual, declared, db, file) {
        return false;
    }
    if !strict_types && stringable_return_coercion_ok(actual, declared, db) {
        return false;
    }
    if has_unrelated_class_arm(actual, declared, db) {
        return true;
    }
    // Non-strict scalar return coercion: PHP silently coerces int/false → bool
    // in non-strict files. Covers the idiomatic `return preg_match(...)` pattern.
    if !strict_types && scalar_return_coercion_ok(actual, declared) {
        return false;
    }
    // Scalar coercion suppression: declared is a structural subtype of actual
    // (declared is more specific — widening is not an error at this level).
    if declared.is_subtype_structural(actual)
        || declared.remove_null().is_subtype_structural(actual)
        || declared.is_subtype_structural(&actual.widen_nested_non_empty())
    {
        return false;
    }
    // Scalar strip suppression: actual without null/false is already compatible.
    // Guard against empty union (e.g. pure-null type): removing null from `null`
    // alone gives an empty union which vacuously passes — that would incorrectly
    // suppress the error.
    if !actual.remove_null().is_empty() && actual.remove_null().is_subtype_structural(declared) {
        return false;
    }
    if !actual.remove_false().is_empty() && actual.remove_false().is_subtype_structural(declared) {
        return false;
    }
    // Suppress LessSpecificReturnStatement (level 4): actual is a supertype of declared
    // (not flagged at default error level).
    if named_object_return_compatible(declared, actual, db, file) {
        return false;
    }
    if named_object_return_compatible(&declared.remove_null(), &actual.remove_null(), db, file) {
        return false;
    }
    true
}

/// A Stringable object returned for `string` in a non-strict file, which PHP casts by `__toString()`.
fn stringable_return_coercion_ok(
    actual: &Type,
    declared: &Type,
    db: &dyn crate::db::MirDatabase,
) -> bool {
    declared.types.iter().any(|d| matches!(d, Atomic::TString))
        && actual.types.iter().all(|a| match a {
            Atomic::TNamedObject { fqcn, .. }
            | Atomic::TSelf { fqcn }
            | Atomic::TStaticObject { fqcn } => {
                crate::db::extends_or_implements(db, fqcn, "Stringable")
                    || crate::db::has_method_in_chain(db, fqcn, "__toString")
            }
            _ => Type::single(a.clone()).is_subtype_structural(declared),
        })
}

/// Stringable classes in `actual` that only fit `declared` by a `__toString()` cast.
fn implicit_string_cast_classes(
    actual: &Type,
    declared: &Type,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Vec<String> {
    if !declared.types.iter().any(|d| matches!(d, Atomic::TString)) {
        return Vec::new();
    }
    actual
        .types
        .iter()
        .filter_map(|a| match a {
            Atomic::TNamedObject { fqcn, .. }
            | Atomic::TSelf { fqcn }
            | Atomic::TStaticObject { fqcn } => Some((a, fqcn)),
            _ => None,
        })
        .filter(|(a, _)| {
            return_type_is_invalid(&Type::single((*a).clone()), declared, true, db, file)
        })
        .map(|(_, fqcn)| fqcn.to_string())
        .collect()
}

/// A returned shape has a scalar or plain-object value that fits no declared shape under the
/// same key; missing keys aren't judged, and no scalar coercion happens inside an array.
fn shape_value_is_invalid(
    actual: &Type,
    declared: &Type,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> bool {
    let mut declared_shapes = Vec::new();
    for d in &declared.types {
        match d {
            Atomic::TKeyedArray { properties, .. } => declared_shapes.push(properties),
            Atomic::TNull | Atomic::TFalse => {}
            _ => return false,
        }
    }
    let plain = |ty: &Type| {
        super::return_type::is_plain_checkable(ty)
            && !ty.contains(|a| matches!(a, Atomic::TClassString(Some(_))))
    };
    !declared_shapes.is_empty()
        && actual.types.iter().any(|a| {
            let Atomic::TKeyedArray { properties, .. } = a else {
                return false;
            };
            declared_shapes.iter().all(|declared_props| {
                properties.iter().any(|(key, prop)| {
                    declared_props.get(key).is_some_and(|d| {
                        plain(&prop.ty)
                            && plain(&d.ty)
                            && return_type_is_invalid(&prop.ty, &d.ty, true, db, file)
                    })
                })
            })
        })
}

/// Some arm of `actual` is a class no declared type can ever hold, so the leniencies for a
/// declared type narrower than `actual` don't apply.
fn has_unrelated_class_arm(
    actual: &Type,
    declared: &Type,
    db: &dyn crate::db::MirDatabase,
) -> bool {
    let concrete_class = |fqcn: &str| {
        matches!(
            crate::db::find_class_like(db, crate::db::Fqcn::from_str(db, fqcn)),
            Some(crate::db::ClassLike::Class(_) | crate::db::ClassLike::Enum(_))
        )
    };
    let declared_classes: Option<Vec<&str>> = declared
        .types
        .iter()
        .filter_map(|d| match d {
            Atomic::TNamedObject { fqcn, .. } => {
                Some(concrete_class(fqcn).then_some(fqcn.as_ref()))
            }
            Atomic::TNull => None,
            _ => Some(None),
        })
        .collect();
    let Some(declared_classes) = declared_classes.filter(|d| !d.is_empty()) else {
        return false;
    };
    // Generic arms mostly come from collapsed conditional returns, too imprecise to trust.
    if actual
        .types
        .iter()
        .any(|a| matches!(a, Atomic::TNamedObject { type_params, .. } if !type_params.is_empty()))
    {
        return false;
    }
    actual.types.iter().any(|a| {
        let Atomic::TNamedObject { fqcn, .. } = a else {
            return false;
        };
        concrete_class(fqcn)
            && declared_classes.iter().all(|d| {
                !crate::db::extends_or_implements(db, fqcn, d)
                    && !crate::db::extends_or_implements(db, d, fqcn)
            })
    })
}

fn projected_template_return_compatible(actual: &Type, declared: &Type) -> bool {
    fn template_name_from_target(target: &Type) -> Option<mir_types::Name> {
        match target.types.as_slice() {
            [Atomic::TTemplateParam { name, .. }] => Some(*name),
            [Atomic::TNamedObject { fqcn, type_params }]
                if type_params.is_empty() && !fqcn.contains('\\') =>
            {
                Some(*fqcn)
            }
            _ => None,
        }
    }

    match (actual.types.as_slice(), declared.types.as_slice()) {
        ([Atomic::TKeyOf { target: a }], [Atomic::TKeyOf { target: d }])
        | ([Atomic::TValueOf { target: a }], [Atomic::TValueOf { target: d }]) => {
            template_name_from_target(a)
                .zip(template_name_from_target(d))
                .is_some_and(|(a, d)| a == d)
        }
        _ => false,
    }
}

use mir_issues::{IssueKind, Location, Severity};
use mir_types::{Atomic, Type};
use php_ast::owned::{Expr, StaticVar};

/// Extracts the `TReturn` (4th) type-param slot from a declared
/// `Generator<TKey,TValue,TSend,TReturn>` return type. Falls back to `mixed`
/// (which skips the return-statement check entirely) when the declared type
/// carries no generic args, e.g. a bare `: Generator` native hint with no
/// corresponding `@return Generator<...>` docblock.
fn generator_return_component(declared: &Type) -> Type {
    for atomic in &declared.types {
        if let Atomic::TNamedObject { fqcn, type_params } = atomic {
            if fqcn
                .as_ref()
                .trim_start_matches('\\')
                .eq_ignore_ascii_case("Generator")
            {
                if let Some(r) = type_params.get(3) {
                    return r.clone();
                }
            }
        }
    }
    Type::mixed()
}

impl<'a> StatementsAnalyzer<'a> {
    // -----------------------------------------------------------------------
    // Return
    // -----------------------------------------------------------------------

    pub(super) fn analyze_return_stmt(
        &mut self,
        opt_expr: &Option<Box<Expr>>,
        stmt: &php_ast::owned::Stmt,
        ctx: &mut crate::flow_state::FlowState,
    ) {
        let stmt_span = stmt.span;
        if let Some(expr) = opt_expr {
            let ret_ty = self.expr_analyzer(ctx).analyze(expr, ctx);
            crate::security::check_weak_random_return(
                &mut self.expr_analyzer(ctx),
                expr,
                ctx,
                stmt_span,
            );
            self.taint_summary.record_overwritten_props(ctx);
            self.taint_summary.record_out_params(ctx);
            if ctx.summarizing_taint {
                let returns_this = matches!(
                    &crate::taint::unwrap_parens(expr).kind,
                    php_ast::owned::ExprKind::Variable(v) if v.trim_start_matches('$') == "this"
                );
                let props = crate::taint::object_prop_taints(expr, ctx, self.db, &self.file);
                self.taint_summary.record_return_props(props, returns_this);
                if let Some(held) = crate::taint::assigned_closure(
                    crate::taint::unwrap_parens(expr),
                    ctx,
                    self.db,
                    &self.file,
                )
                .and_then(|c| crate::taint::HeldClosure::of(&c))
                {
                    self.taint_summary.record_return_closure(held);
                }
            }
            if !ctx.summarizing_taint && !ctx.summarizes_closure {
                // Nothing reads this body's summary.
            } else if crate::taint::is_injection_safe_type(&ret_ty) {
                self.taint_summary
                    .record_return(crate::taint::Taint::NONE, crate::taint::Taint::NONE);
                self.taint_summary
                    .record_return_keys(Some(crate::taint::Taint::NONE));
                self.taint_summary
                    .record_return_element_keys(Some(crate::taint::Taint::NONE));
                self.taint_summary
                    .record_return_elements(Some(crate::flow_state::KeyTaint::default()));
            } else {
                let mut returned = crate::taint::expr_taint(expr, ctx, self.db, &self.file);
                // Its properties carry the data, recorded above; a parameter or `$this` passes through.
                if ctx.summarizing_taint
                    && crate::taint::is_opaque_object_type(self.db, &self.file, &ret_ty)
                {
                    let passes_through = matches!(
                        &crate::taint::unwrap_parens(expr).kind,
                        php_ast::owned::ExprKind::Variable(v)
                            if v.trim_start_matches('$') == "this"
                                || ctx.param_names.contains(&mir_types::Name::new(v.trim_start_matches('$')))
                    );
                    returned = if passes_through {
                        returned.labels()
                    } else {
                        crate::taint::Taint::NONE
                    };
                }
                if !returned.concrete().is_empty() && self.taint_summary.source_via.is_none() {
                    let trail = crate::taint::taint_trail(
                        expr,
                        returned.concrete(),
                        ctx,
                        self.db,
                        &self.file,
                        self.source,
                    );
                    self.taint_summary.record_source_via(&trail);
                }
                let parts = crate::taint::param_parts(expr, ctx, self.db, &self.file);
                let if_null = crate::taint::source_if_param_null(expr, ctx, self.db, &self.file)
                    .or_else(|| {
                        crate::taint::source_if_null_default(expr, ctx, &self.taint_summary)
                    })
                    .or_else(|| {
                        crate::taint::null_param_on_path(ctx)
                            .map(|param| (param, returned.concrete()))
                            .filter(|(_, source)| !source.is_empty())
                    });
                match (if_null, crate::taint::flag_on_path(ctx)) {
                    (Some((param, if_null)), _) => self
                        .taint_summary
                        .record_return_if_null(returned, parts, param, if_null),
                    (None, Some((param, value))) => self
                        .taint_summary
                        .record_return_if_flag(returned, parts, param, value),
                    (None, None) => self.taint_summary.record_return(returned, parts),
                }
                // Key names known only in part may still carry anything the value does.
                let keys = crate::taint::param_aware_key_names(expr, ctx, self.db, &self.file)
                    .or_else(|| {
                        let names = crate::taint::key_names_taint(expr, ctx);
                        (returned.is_empty() || !names.is_empty()).then_some(returned | names)
                    });
                self.taint_summary.record_return_keys(keys);
                self.taint_summary.record_return_element_keys(
                    crate::taint::exact_element_key_names(expr, ctx, self.db, &self.file),
                );
                self.taint_summary.record_return_elements(
                    crate::expr::assignment::returned_key_taints(expr, ctx, self.db, &self.file),
                );
            }

            // If there's a bare `@var Type` (no variable name) on the return statement,
            // use the annotated type for the return-type compatibility check.
            // `@var Type $name` with a variable name narrows the variable (handled in
            // analyze_stmts loop), not the return type.
            let doc = crate::parser::find_preceding_docblock(self.source, stmt_span.start);
            let check_ty = self
                .extract_var_annotations_from(
                    doc,
                    ctx.self_fqcn.as_deref(),
                    ctx.template_method().map(|m| &**m),
                    ctx.template_function().map(|f| &**f),
                )
                .into_iter()
                .find(|a| a.name.is_none())
                .map_or_else(|| ret_ty.clone(), |a| a.ty);

            // Check against declared return type. Inside a generator, `return <expr>;`
            // sets `Generator::getReturn()`'s value (the `TReturn`/4th type-param slot
            // of `Generator<K,V,S,R>`), not the generator object itself — compare
            // against that component instead of the whole declared `Generator` type.
            let generator_declared;
            let declared_opt = if ctx.is_generator {
                generator_declared = ctx
                    .fn_return_type
                    .as_deref()
                    .map(generator_return_component);
                generator_declared.as_ref()
            } else {
                ctx.fn_return_type.as_deref()
            };
            if let Some(declared) = &declared_opt
                .cloned()
                .map(|d| crate::subtype::resolve_template_types(self.db, d))
            {
                // Check return type compatibility. Special case: `void` functions must not
                // return any value (named_object_return_compatible considers TVoid compatible
                // with TNull, so handle void separately to avoid false suppression), and
                // `never` functions must not return at all.
                let has_invalid = !declared.contains(|t| matches!(t, Atomic::TConditional { .. }))
                    && ((declared.is_void() && !check_ty.is_void() && !check_ty.is_mixed())
                        || declared.is_never()
                        || return_type_is_invalid(
                            &check_ty,
                            declared,
                            ctx.strict_types,
                            self.db,
                            &self.file,
                        ));
                let is_mixed_return = !has_invalid
                    && !declared.is_void()
                    && !declared.is_mixed()
                    && check_ty.is_mixed()
                    && !declared.contains(|t| match t {
                        Atomic::TConditional { .. } => true,
                        // Unresolved while its object is itself a template.
                        Atomic::TNamedObject { fqcn, .. } => crate::subtype::is_type_operator(fqcn),
                        _ => false,
                    });
                if !has_invalid && !ctx.strict_types {
                    for class in
                        implicit_string_cast_classes(&check_ty, declared, self.db, &self.file)
                    {
                        let (line, line_end, col_start, col_end) = self.span_to_location(stmt_span);
                        let mut issue = mir_issues::Issue::new(
                            IssueKind::ImplicitToStringCast { class },
                            Location {
                                file: self.file.clone(),
                                line,
                                line_end,
                                col_start,
                                col_end: crate::diagnostics::clamp_col_end(
                                    line, line_end, col_start, col_end,
                                ),
                            },
                        );
                        issue.severity = Severity::Info;
                        self.issues.add(issue);
                    }
                }
                if is_mixed_return {
                    let (line, line_end, col_start, col_end) = self.span_to_location(stmt_span);
                    self.issues.add(
                        mir_issues::Issue::new(
                            IssueKind::MixedReturnStatement {
                                declared: format!("{declared}"),
                            },
                            Location {
                                file: self.file.clone(),
                                line,
                                line_end,
                                col_start,
                                col_end: crate::diagnostics::clamp_col_end(
                                    line, line_end, col_start, col_end,
                                ),
                            },
                        )
                        .with_snippet(
                            crate::parser::span_text(self.source, stmt_span).unwrap_or_default(),
                        ),
                    );
                } else if has_invalid {
                    let less_specific = !declared.is_void()
                        && !declared.is_never()
                        && crate::expr::helpers::is_supertype_array(&check_ty, declared, self.db);
                    let (expected, actual) = (format!("{declared}"), format!("{ret_ty}"));
                    let kind = if less_specific {
                        IssueKind::LessSpecificReturnStatement { expected, actual }
                    } else {
                        IssueKind::InvalidReturnType { expected, actual }
                    };
                    let (line, line_end, col_start, col_end) = self.span_to_location(stmt_span);
                    self.issues.add(
                        mir_issues::Issue::new(
                            kind,
                            Location {
                                file: self.file.clone(),
                                line,
                                line_end,
                                col_start,
                                col_end: crate::diagnostics::clamp_col_end(
                                    line, line_end, col_start, col_end,
                                ),
                            },
                        )
                        .with_snippet(
                            crate::parser::span_text(self.source, stmt_span).unwrap_or_default(),
                        ),
                    );
                } else if !declared.is_void()
                    && !declared.is_mixed()
                    && !declared.contains(|t| matches!(t, Atomic::TNull))
                    && !declared.contains(|t| matches!(t, Atomic::TConditional { .. }))
                    // A bare (unresolved-to-call-site) template param's own atom is
                    // never TNull even when its bound is nullable (e.g. `T of empty`,
                    // whose expansion includes null) — the body-internal `check_ty`
                    // below IS resolved against the bound, so comparing it against
                    // this unresolved `declared` would otherwise false-positive on
                    // every such template. Skip rather than risk that mismatch.
                    && !declared.contains(|t| matches!(t, Atomic::TTemplateParam { .. }))
                    && check_ty.contains(|t| matches!(t, Atomic::TNull))
                    && !check_ty.remove_null().is_empty()
                    && !return_type_is_invalid(
                        &check_ty.remove_null(),
                        declared,
                        ctx.strict_types,
                        self.db,
                        &self.file,
                    )
                {
                    // The actual type contains null but declared doesn't allow it,
                    // and the non-null part is otherwise compatible → NullableReturnStatement.
                    let (line, line_end, col_start, col_end) = self.span_to_location(stmt_span);
                    self.issues.add(
                        mir_issues::Issue::new(
                            IssueKind::NullableReturnStatement {
                                expected: format!("{declared}"),
                                actual: format!("{}", super::erase_templates_to_bounds(&ret_ty)),
                            },
                            Location {
                                file: self.file.clone(),
                                line,
                                line_end,
                                col_start,
                                col_end: crate::diagnostics::clamp_col_end(
                                    line, line_end, col_start, col_end,
                                ),
                            },
                        )
                        .with_snippet(
                            crate::parser::span_text(self.source, stmt_span).unwrap_or_default(),
                        ),
                    );
                }
            }
            self.return_types.push(ret_ty);
        } else {
            self.taint_summary.record_overwritten_props(ctx);
            self.taint_summary.record_out_params(ctx);
            self.return_types.push(Type::single(Atomic::TVoid));
            // Bare `return;` from a non-void declared function is an error,
            // except inside a generator where it terminates iteration. A bare
            // return yields null, so it is also valid when the declared type
            // allows null (`?T`) or includes `void` in a union (`T|void`) — in
            // both cases `is_void()` (single-atomic) misses it, so check
            // `contains` for `TVoid`/`TNull`.
            if !ctx.is_generator {
                if let Some(declared) = &ctx.fn_return_type.clone() {
                    if !declared.is_void()
                        && !declared.is_mixed()
                        && !declared.contains(|t| matches!(t, Atomic::TVoid | Atomic::TNull))
                    {
                        let (line, line_end, col_start, col_end) = self.span_to_location(stmt_span);
                        self.issues.add(
                            mir_issues::Issue::new(
                                IssueKind::InvalidReturnType {
                                    expected: format!("{declared}"),
                                    actual: "void".to_string(),
                                },
                                Location {
                                    file: self.file.clone(),
                                    line,
                                    line_end,
                                    col_start,
                                    col_end: crate::diagnostics::clamp_col_end(
                                        line, line_end, col_start, col_end,
                                    ),
                                },
                            )
                            .with_snippet(
                                crate::parser::span_text(self.source, stmt_span)
                                    .unwrap_or_default(),
                            ),
                        );
                    }
                }
            }
        }
        ctx.diverges = true;
    }

    // -----------------------------------------------------------------------
    // Throw
    // -----------------------------------------------------------------------

    /// Add an exception message's taint to the innermost `try`, or to the summary when none
    /// catches it here.
    pub(super) fn record_thrown_message(
        &mut self,
        message: crate::taint::Taint,
        ctx: &crate::flow_state::FlowState,
    ) {
        match self.thrown_messages.last_mut() {
            Some(frame) => *frame |= message,
            None if ctx.summarizing_taint => self.taint_summary.throws |= message,
            None => {}
        }
    }

    pub(super) fn analyze_throw_stmt(
        &mut self,
        expr: &Expr,
        stmt_span: php_ast::Span,
        ctx: &mut crate::flow_state::FlowState,
    ) {
        let thrown_ty = self.expr_analyzer(ctx).analyze(expr, ctx);
        let message = crate::taint::object_prop_taints(expr, ctx, self.db, &self.file)
            .into_iter()
            .filter(|(prop, _)| prop.as_str() == crate::taint::THROWABLE_MESSAGE)
            .fold(crate::taint::Taint::NONE, |acc, (_, taint)| acc | taint);
        self.record_thrown_message(message, ctx);
        // If the thrown expression is a template-typed param variable, @throws is the
        // caller's responsibility — suppress MissingThrowsDocblock for those.
        let thrown_is_template_param = if let php_ast::owned::ExprKind::Variable(name) = &expr.kind
        {
            let var_name = mir_types::Name::from(name.trim_start_matches('$'));
            ctx.template_typed_params.contains(&var_name)
        } else {
            false
        };
        // Validate that the thrown type extends Throwable
        for atomic in &thrown_ty.types {
            match atomic {
                mir_types::Atomic::TNamedObject { fqcn, .. } => {
                    let resolved = crate::db::resolve_name(self.db, &self.file, fqcn);
                    let is_throwable = resolved == "Throwable"
                        || resolved == "Exception"
                        || resolved == "Error"
                        || fqcn.as_ref() == "Throwable"
                        || fqcn.as_ref() == "Exception"
                        || fqcn.as_ref() == "Error"
                        || crate::db::extends_or_implements(self.db, &resolved, "Throwable")
                        || crate::db::extends_or_implements(self.db, &resolved, "Exception")
                        || crate::db::extends_or_implements(self.db, &resolved, "Error")
                        || crate::db::extends_or_implements(self.db, fqcn, "Throwable")
                        || crate::db::extends_or_implements(self.db, fqcn, "Exception")
                        || crate::db::extends_or_implements(self.db, fqcn, "Error")
                        // Suppress if class has unknown ancestors (might be Throwable)
                        || crate::db::has_unknown_ancestor(self.db, &resolved)
                        || crate::db::has_unknown_ancestor(self.db, fqcn)
                        // Suppress if class is not in codebase at all (could be extension class)
                        || (!crate::db::class_exists(self.db, &resolved) && !crate::db::class_exists(self.db, fqcn));
                    if !is_throwable {
                        let (line, line_end, col_start, col_end) = self.span_to_location(stmt_span);
                        self.issues.add(mir_issues::Issue::new(
                            IssueKind::InvalidThrow {
                                ty: fqcn.to_string(),
                            },
                            Location {
                                file: self.file.clone(),
                                line,
                                line_end,
                                col_start,
                                col_end: crate::diagnostics::clamp_col_end(
                                    line, line_end, col_start, col_end,
                                ),
                            },
                        ));
                    } else {
                        // Check if thrown exception is covered by @throws declarations
                        let thrown_fqcn = if crate::db::class_exists(self.db, &resolved) {
                            &resolved
                        } else {
                            fqcn.as_ref()
                        };
                        let throw_is_covered = |declared: &std::sync::Arc<str>| {
                            declared.as_ref() == thrown_fqcn
                                || crate::db::extends_or_implements(
                                    self.db,
                                    thrown_fqcn,
                                    declared.as_ref(),
                                )
                        };
                        if ctx.in_function_like
                            && !thrown_is_template_param
                            && (ctx.fn_throws_void
                                || (!crate::db::is_unchecked_exception(self.db, thrown_fqcn)
                                    && !ctx.fn_declared_throws.iter().any(throw_is_covered)))
                            && !ctx.locally_caught_throws.iter().any(throw_is_covered)
                        {
                            let (line, line_end, col_start, col_end) =
                                self.span_to_location(stmt_span);
                            self.issues.add(mir_issues::Issue::new(
                                IssueKind::MissingThrowsDocblock {
                                    class: thrown_fqcn.to_string(),
                                },
                                Location {
                                    file: self.file.clone(),
                                    line,
                                    line_end,
                                    col_start,
                                    col_end: crate::diagnostics::clamp_col_end(
                                        line, line_end, col_start, col_end,
                                    ),
                                },
                            ));
                        }
                    }
                }
                // self/static/parent resolve to the class itself — check via fqcn
                mir_types::Atomic::TSelf { fqcn }
                | mir_types::Atomic::TStaticObject { fqcn }
                | mir_types::Atomic::TParent { fqcn } => {
                    let resolved = crate::db::resolve_name(self.db, &self.file, fqcn);
                    let is_throwable = resolved == "Throwable"
                        || resolved == "Exception"
                        || resolved == "Error"
                        || crate::db::extends_or_implements(self.db, &resolved, "Throwable")
                        || crate::db::extends_or_implements(self.db, &resolved, "Exception")
                        || crate::db::extends_or_implements(self.db, &resolved, "Error")
                        || crate::db::extends_or_implements(self.db, fqcn, "Throwable")
                        || crate::db::extends_or_implements(self.db, fqcn, "Exception")
                        || crate::db::extends_or_implements(self.db, fqcn, "Error")
                        || crate::db::has_unknown_ancestor(self.db, &resolved)
                        || crate::db::has_unknown_ancestor(self.db, fqcn);
                    if !is_throwable {
                        let (line, line_end, col_start, col_end) = self.span_to_location(stmt_span);
                        self.issues.add(mir_issues::Issue::new(
                            IssueKind::InvalidThrow {
                                ty: fqcn.to_string(),
                            },
                            Location {
                                file: self.file.clone(),
                                line,
                                line_end,
                                col_start,
                                col_end: crate::diagnostics::clamp_col_end(
                                    line, line_end, col_start, col_end,
                                ),
                            },
                        ));
                    } else {
                        // Check if thrown exception is covered by @throws declarations
                        let thrown_fqcn = if crate::db::class_exists(self.db, &resolved) {
                            &resolved
                        } else {
                            fqcn.as_ref()
                        };
                        let throw_is_covered = |declared: &std::sync::Arc<str>| {
                            declared.as_ref() == thrown_fqcn
                                || crate::db::extends_or_implements(
                                    self.db,
                                    thrown_fqcn,
                                    declared.as_ref(),
                                )
                        };
                        if ctx.in_function_like
                            && !thrown_is_template_param
                            && (ctx.fn_throws_void
                                || (!crate::db::is_unchecked_exception(self.db, thrown_fqcn)
                                    && !ctx.fn_declared_throws.iter().any(throw_is_covered)))
                            && !ctx.locally_caught_throws.iter().any(throw_is_covered)
                        {
                            let (line, line_end, col_start, col_end) =
                                self.span_to_location(stmt_span);
                            self.issues.add(mir_issues::Issue::new(
                                IssueKind::MissingThrowsDocblock {
                                    class: thrown_fqcn.to_string(),
                                },
                                Location {
                                    file: self.file.clone(),
                                    line,
                                    line_end,
                                    col_start,
                                    col_end: crate::diagnostics::clamp_col_end(
                                        line, line_end, col_start, col_end,
                                    ),
                                },
                            ));
                        }
                    }
                }
                // `never` (`throw throw $e`) evaluates to nothing, so nothing invalid is thrown.
                mir_types::Atomic::TMixed
                | mir_types::Atomic::TNever
                | mir_types::Atomic::TObject
                | mir_types::Atomic::TObjectShape { .. } => {}
                // `A&B` is throwable when any part is (`new class extends \Exception implements I {}`).
                mir_types::Atomic::TIntersection { parts }
                    if parts.iter().flat_map(|p| p.types.iter()).any(|a| match a {
                        mir_types::Atomic::TNamedObject { fqcn, .. } => {
                            let r = crate::db::resolve_name(self.db, &self.file, fqcn);
                            r == "Throwable"
                                || crate::db::extends_or_implements(self.db, &r, "Throwable")
                                || crate::db::has_unknown_ancestor(self.db, &r)
                                || !crate::db::class_exists(self.db, &r)
                        }
                        _ => false,
                    }) => {}
                // Template params with a throwable bound are valid to throw; the caller owns
                // any @throws declaration — suppress both InvalidThrow and MissingThrowsDocblock.
                mir_types::Atomic::TTemplateParam { as_type, .. } => {
                    let bound_throwable = as_type.types.iter().any(|a| match a {
                        mir_types::Atomic::TNamedObject { fqcn, .. } => {
                            let r = crate::db::resolve_name(self.db, &self.file, fqcn);
                            r == "Throwable"
                                || r == "Exception"
                                || r == "Error"
                                || crate::db::extends_or_implements(self.db, &r, "Throwable")
                        }
                        mir_types::Atomic::TMixed
                        | mir_types::Atomic::TObject
                        | mir_types::Atomic::TObjectShape { .. } => true,
                        _ => false,
                    });
                    if !bound_throwable {
                        let (line, line_end, col_start, col_end) = self.span_to_location(stmt_span);
                        self.issues.add(mir_issues::Issue::new(
                            IssueKind::InvalidThrow {
                                ty: format!("{thrown_ty}"),
                            },
                            Location {
                                file: self.file.clone(),
                                line,
                                line_end,
                                col_start,
                                col_end: crate::diagnostics::clamp_col_end(
                                    line, line_end, col_start, col_end,
                                ),
                            },
                        ));
                    }
                }
                _ => {
                    let (line, line_end, col_start, col_end) = self.span_to_location(stmt_span);
                    self.issues.add(mir_issues::Issue::new(
                        IssueKind::InvalidThrow {
                            ty: format!("{thrown_ty}"),
                        },
                        Location {
                            file: self.file.clone(),
                            line,
                            line_end,
                            col_start,
                            col_end: crate::diagnostics::clamp_col_end(
                                line, line_end, col_start, col_end,
                            ),
                        },
                    ));
                }
            }
        }
        ctx.diverges = true;
    }

    // -----------------------------------------------------------------------
    // Break
    // -----------------------------------------------------------------------

    pub(super) fn analyze_break_stmt(
        &mut self,
        ctx: &mut crate::flow_state::FlowState,
        level: usize,
    ) {
        // Save the context at the break point so the post-loop context of
        // the TARGETED loop accounts for this early-exit path. `break 1`
        // (the default) targets the innermost loop (top of the stack);
        // `break N` skips N-1 enclosing loops and targets the one N levels
        // out, so it must land in that loop's bucket, not the innermost
        // one — otherwise the intervening loops' own post-loop state wrongly
        // treats the path as "fell through to loop end" instead of "skipped
        // entirely", producing false-positive UnreachableCode after them.
        let stack_len = self.break_ctx_stack.len();
        if level >= 1 && level <= stack_len {
            self.break_ctx_stack[stack_len - level].push(ctx.clone());
        }
        // FlowState after an unconditional break is dead; don't continue
        // emitting issues for code after this point.
        ctx.diverges = true;
    }

    // -----------------------------------------------------------------------
    // Continue
    // -----------------------------------------------------------------------

    pub(super) fn analyze_continue_stmt(
        &mut self,
        ctx: &mut crate::flow_state::FlowState,
        level: usize,
    ) {
        // `switch` counts as one level of loop nesting for break/continue
        // purposes in PHP — a bare `continue;` (level 1) inside a switch with
        // no enclosing loop, or any `continue N` whose Nth enclosing
        // construct is a switch rather than a real loop, behaves exactly
        // like `break`: it exits the switch, it does NOT continue an outer
        // loop. Real-loop continues are retained separately so finite-loop
        // normal exits include them without making infinite loops reachable.
        let stack_len = self.loop_kind_stack.len();
        let target_idx = level
            .checked_sub(1)
            .and_then(|offset| stack_len.checked_sub(offset + 1));
        if let Some(target_idx) = target_idx {
            if self.loop_kind_stack[target_idx] {
                self.continue_ctx_stack[target_idx].push(ctx.clone());
            } else {
                // A continue targeting a switch exits that switch, just like
                // break, so it contributes to its break context instead.
                self.break_ctx_stack[target_idx].push(ctx.clone());
            }
        }
        // Either way, this path doesn't fall through to the code after it.
        ctx.diverges = true;
    }

    // -----------------------------------------------------------------------
    // Unset
    // -----------------------------------------------------------------------

    pub(super) fn analyze_unset_stmt(
        &mut self,
        vars: &[php_ast::owned::Expr],
        ctx: &mut crate::flow_state::FlowState,
    ) {
        for var in vars.iter() {
            crate::narrowing::forget_element_write(var, ctx);
            if let php_ast::owned::ExprKind::Variable(name) = &var.kind {
                ctx.unset_var(name.trim_start_matches('$'));
            } else {
                // `unset($obj->prop)` mutates the property just as much as a
                // plain `$obj->prop = x` assignment does — run the same
                // pure/immutable/external-mutation-free checks.
                if let php_ast::owned::ExprKind::PropertyAccess(pa) = &var.kind {
                    self.expr_analyzer(ctx)
                        .check_property_write_purity(pa, ctx, var.span);
                    self.expr_analyzer(ctx)
                        .check_property_readonly_write(pa, ctx, var.span, false, true);
                } else if let php_ast::owned::ExprKind::ArrayAccess(aa) = &var.kind {
                    if let Some(root) = crate::expr::root_receiver_var(var) {
                        ctx.drop_guards_on(mir_types::Name::from(root.trim_start_matches('$')));
                    }
                    if let (php_ast::owned::ExprKind::Variable(name), Some(key)) = (
                        &aa.array.kind,
                        crate::expr::assignment::literal_key_name(aa.index.as_ref()),
                    ) {
                        ctx.write_key_taint(name, Some(key), crate::taint::Taint::NONE, true);
                    }
                    // `unset($this->arr['key'])` mutates the property's
                    // contents just as much as `unset($this->prop)` does --
                    // walk through any nested array-access layers to find a
                    // property-access base and run the same purity check.
                    let mut base = &aa.array;
                    loop {
                        match &base.kind {
                            php_ast::owned::ExprKind::ArrayAccess(inner) => base = &inner.array,
                            php_ast::owned::ExprKind::PropertyAccess(pa) => {
                                self.expr_analyzer(ctx)
                                    .check_property_write_purity(pa, ctx, var.span);
                                self.expr_analyzer(ctx)
                                    .check_property_readonly_write(pa, ctx, var.span, true, true);
                                if let (Some(obj_key), Some(prop)) = (
                                    crate::narrowing::chained_prop_receiver_key(&pa.object),
                                    crate::expr::helpers::extract_string_from_expr(&pa.property),
                                ) {
                                    ctx.clear_prop_refined(&obj_key, &prop);
                                }
                                break;
                            }
                            // `unset(self::$store[$k])` / `unset(Foo::$store[$k])`
                            // mutates the static property's contents just as much
                            // as the instance-property arm above does — mirrors
                            // the plain static-property array-index-WRITE check
                            // (assignment.rs), which this loop had no counterpart
                            // for at all (fell through to the `_ => break` below).
                            php_ast::owned::ExprKind::StaticPropertyAccess(spa) => {
                                if let Some((fqcn, prop_name)) =
                                    crate::expr::assignment::resolve_static_prop_target(
                                        spa, ctx, self.db, &self.file,
                                    )
                                {
                                    if ctx.is_in_pure_fn || ctx.is_in_immutable_method {
                                        self.expr_analyzer(ctx).emit(
                                            IssueKind::ImpureStaticPropertyAssignment {
                                                class: fqcn.to_string(),
                                                property: prop_name.clone(),
                                            },
                                            Severity::Warning,
                                            var.span,
                                        );
                                    }
                                    self.expr_analyzer(ctx)
                                        .check_static_prop_offset_write_visibility(
                                            &fqcn, &prop_name, ctx, var.span,
                                        );
                                    if let Some((owner_cls, prop_def)) =
                                        crate::db::find_property_in_chain(
                                            self.db,
                                            crate::db::Fqcn::from_str(self.db, fqcn.as_ref()),
                                            &prop_name,
                                        )
                                    {
                                        if prop_def.is_readonly {
                                            self.expr_analyzer(ctx).emit(
                                                IssueKind::ReadonlyPropertyAssignment {
                                                    class: owner_cls.to_string(),
                                                    property: prop_name,
                                                    unset: false,
                                                },
                                                Severity::Error,
                                                var.span,
                                            );
                                        }
                                    }
                                }
                                break;
                            }
                            // `unset($items['k'])` on a by-ref PARAMETER or
                            // a superglobal mutates it exactly as much as a
                            // plain `$items['k'] = …` write does, so a bare
                            // variable base gets the same checks as the
                            // property/static-property arms above.
                            php_ast::owned::ExprKind::Variable(name) => {
                                self.expr_analyzer(ctx).check_var_write_purity(
                                    name.trim_start_matches('$'),
                                    ctx,
                                    var.span,
                                );
                                break;
                            }
                            _ => break,
                        }
                    }
                }
                // `unset($arr[$key])` / `unset($obj->prop)`: analyze the target
                // so the variables it reads (e.g. the array-access key) count as
                // uses — otherwise a foreach value used only as an unset key is
                // wrongly reported UnusedForeachValue. Wrapped in an existence
                // check like isset/empty: `unset()` is itself an existence-
                // oriented operation, so unsetting a dynamic/magic property
                // must not falsely report UndefinedProperty.
                self.expr_analyzer(ctx)
                    .with_existence_check(|ea| ea.analyze(var, ctx));
                // `unset($arr['key'])` genuinely removes that key from the
                // array's tracked shape — without this, a later `$arr['key']`
                // read still sees the (now-stale) pre-unset type instead of
                // being flagged as a non-existent offset.
                if let php_ast::owned::ExprKind::ArrayAccess(aa) = &var.kind {
                    if let (Some(name), Some(idx)) = (
                        crate::expr::helpers::extract_simple_var(&aa.array),
                        &aa.index,
                    ) {
                        let current = ctx.get_var(name);
                        let updated =
                            match crate::expr::helpers::literal_array_key_of_kind(&idx.kind) {
                                Some(key) => {
                                    crate::expr::helpers::remove_key_from_shapes(&current, &key)
                                }
                                None => current.clone(),
                            };
                        // Removing an element may leave the array empty.
                        let updated = updated.widen_non_empty();
                        if updated != current {
                            ctx.set_var(name, updated);
                        }
                    }
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Static variable declaration
    // -----------------------------------------------------------------------

    pub(super) fn analyze_static_var_stmt(
        &mut self,
        vars: &[StaticVar],
        ctx: &mut crate::flow_state::FlowState,
    ) {
        for sv in vars.iter() {
            let ty = match &sv.default {
                Some(default) => self.expr_analyzer(ctx).analyze(default, ctx),
                None => Type::mixed(), // static vars are indeterminate on entry
            };
            let name_str = sv.name.as_str().unwrap_or("").to_string();
            let name = name_str.trim_start_matches('$');
            // Purity check: using a static variable in a @pure function.
            if ctx.is_in_pure_fn {
                let (line, col_start) = self.offset_to_line_col(sv.span.start);
                let (line_end, col_end) = self.offset_to_line_col(sv.span.end);
                self.issues.add(mir_issues::Issue::new(
                    IssueKind::ImpureStaticVariable {
                        variable: name.to_string(),
                    },
                    Location {
                        file: self.file.clone(),
                        line,
                        line_end,
                        col_start,
                        col_end: crate::diagnostics::clamp_col_end(
                            line, line_end, col_start, col_end,
                        ),
                    },
                ));
            }
            self.record_symbol_for_var(sv.name.span, name, ty.clone());
            ctx.set_var(name, ty);
            ctx.alias_var(name);
            ctx.unbind_ref(name);
            std::sync::Arc::make_mut(&mut ctx.static_var_names).insert(mir_types::Name::from(name));
            let (line, col_start) = self.offset_to_line_col(sv.span.start);
            let (line_end, col_end) = self.offset_to_line_col(sv.span.end);
            ctx.record_var_location(name, line, col_start, line_end, col_end);
        }
    }

    // -----------------------------------------------------------------------
    // Global declaration
    // -----------------------------------------------------------------------

    /// The type the enclosing function's or method's own `@global` tag gives global `name`.
    fn declared_global_type(&self, name: &str, ctx: &crate::flow_state::FlowState) -> Option<Type> {
        let find = |globals: &[(std::sync::Arc<str>, Type)]| {
            globals
                .iter()
                .find(|(global, _)| global.as_ref() == name)
                .map(|(_, ty)| ty.clone())
        };
        match (ctx.self_fqcn.as_deref(), ctx.current_method_name.as_deref()) {
            (Some(fqcn), Some(method)) => {
                let (_, def) = crate::db::find_method_in_chain(
                    self.db,
                    crate::db::Fqcn::from_str(self.db, fqcn),
                    &crate::util::php_ident_lowercase(method),
                )?;
                find(&def.globals)
            }
            _ => {
                let fqn = ctx.current_function_fqn.as_deref()?;
                let def = crate::db::find_function_from(
                    self.db,
                    &self.file,
                    crate::db::Fqcn::from_str(self.db, fqn),
                )?;
                find(&def.globals)
            }
        }
    }

    pub(super) fn analyze_global_stmt(
        &mut self,
        vars: &[php_ast::owned::Expr],
        ctx: &mut crate::flow_state::FlowState,
    ) {
        for var in vars.iter() {
            if let php_ast::owned::ExprKind::Variable(name) = &var.kind {
                let var_name = name.trim_start_matches('$');
                // Purity check: using a global variable in a @pure function.
                // Deliberately NOT also gated on is_in_immutable_method: this
                // fires at the DECLARATION site regardless of whether `$bar`
                // is later written or only read, and @mutation-free's
                // "nothing external" contract is about writes, not reads — a
                // pre-existing fixture (impure_global_immutable.phpt) pins a
                // read-only `global $bar; return $bar;` under an immutable
                // class as correctly unflagged. @pure's stricter
                // referential-transparency contract (no dependency on hidden
                // external state at all, read or write) is genuinely
                // different from @mutation-free's, unlike the static-
                // property/by-ref-param WRITE checks above.
                if ctx.is_in_pure_fn {
                    let (line, col_start) = self.offset_to_line_col(var.span.start);
                    let (line_end, col_end) = self.offset_to_line_col(var.span.end);
                    self.issues.add(mir_issues::Issue::new(
                        IssueKind::ImpureGlobalVariable {
                            variable: var_name.to_string(),
                        },
                        Location {
                            file: self.file.clone(),
                            line,
                            line_end,
                            col_start,
                            col_end: crate::diagnostics::clamp_col_end(
                                line, line_end, col_start, col_end,
                            ),
                        },
                    ));
                }
                let ty = self
                    .declared_global_type(var_name, ctx)
                    .or_else(|| self.db.global_var_type(var_name))
                    .unwrap_or_else(Type::mixed);
                self.record_symbol_for_var(var.span, var_name, ty.clone());
                ctx.set_var(var_name, ty);
                ctx.alias_var(var_name);
                ctx.unbind_ref(var_name);
                ctx.mark_escaped(var_name, None);
                ctx.set_var_taint(
                    var_name,
                    crate::db::global_var_taint(
                        self.db,
                        &self.file,
                        var_name,
                        !ctx.skips_global_writers,
                    ),
                );
                self.taint_summary.declare_global(var_name);
                std::sync::Arc::make_mut(&mut ctx.byref_param_names)
                    .insert(mir_types::Name::from(var_name));
                let (line, col_start) = self.offset_to_line_col(var.span.start);
                let (line_end, col_end) = self.offset_to_line_col(var.span.end);
                ctx.record_var_location(var_name, line, col_start, line_end, col_end);
            }
        }
    }

    // -----------------------------------------------------------------------
    // Declare
    // -----------------------------------------------------------------------

    pub(super) fn analyze_declare_stmt(
        &mut self,
        d: &php_ast::owned::DeclareStmt,
        ctx: &mut crate::flow_state::FlowState,
    ) {
        for (name, _val) in d.directives.iter() {
            if name.as_ref() == "strict_types" {
                ctx.strict_types = true;
            }
        }
        if let Some(body) = &d.body {
            self.analyze_stmt(body, ctx);
        }
    }
}
