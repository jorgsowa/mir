use crate::ast_ext::ArgExt as _;
mod args;
mod array_builtins;
mod builtin_purity;
mod callable;
mod deprecated_forms;
mod function;
pub(crate) mod method;
mod opaque_callback;
mod static_call;

pub use args::{
    check_constructor_args, distinct_spans_for_expansion, expand_sole_spread_arg,
    spread_element_type, CheckArgsParams,
};
pub(crate) use args::{
    converts_to, only_scalars, scalar_refinement_coercion, stringable_coercion_ok,
    substitute_static_in_return, unpacked_arg_type,
};
pub(crate) use callable::callable_string_token_span;
pub(crate) use function::{extract_class_docblock, report_undefined_function};
pub(crate) use static_call::{
    analyze_with_scope_override, closure_rebind, closure_this_param_rebind, is_closure_literal,
    ClosureRebind,
};

pub struct CallAnalyzer;

/// Reports exceptions a callee may throw that the caller neither catches nor declares.
/// Unchecked exceptions only count under `@throws void`; `void_only` limits the check to that case.
pub(crate) fn check_callee_throws(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    ctx: &crate::flow_state::FlowState,
    callee_throws: &[std::sync::Arc<str>],
    span: php_ast::Span,
    void_only: bool,
) {
    if !ctx.in_function_like || (void_only && !ctx.fn_throws_void) {
        return;
    }
    for callee_throw in callee_throws {
        let is_covered = |declared: &std::sync::Arc<str>| {
            declared.as_ref() == callee_throw.as_ref()
                || crate::db::extends_or_implements(ea.db, callee_throw, declared)
        };
        if ctx.locally_caught_throws.iter().any(is_covered) {
            continue;
        }
        if !ctx.fn_throws_void
            && (crate::db::is_unchecked_exception(ea.db, callee_throw)
                || ctx.fn_declared_throws.iter().any(is_covered))
        {
            continue;
        }
        ea.emit(
            mir_issues::IssueKind::MissingThrowsDocblock {
                class: callee_throw.to_string(),
            },
            mir_issues::Severity::Info,
            span,
        );
    }
}

/// Treats exceptions thrown by closures passed to `@param-immediately-invoked-callable`
/// parameters as thrown by the call itself.
pub(crate) fn check_immediately_invoked_closure_throws(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    ctx: &crate::flow_state::FlowState,
    params: &[mir_codebase::definitions::DeclaredParam],
    immediately_invoked: &[std::sync::Arc<str>],
    args: &[php_ast::owned::Arg],
    span: php_ast::Span,
) {
    if immediately_invoked.is_empty() || !ctx.in_function_like {
        return;
    }
    for (i, arg) in args.iter().enumerate() {
        if arg.unpack() {
            break;
        }
        let param = match &arg.name {
            Some(n) => {
                let name = crate::parser::name_to_string_owned(n);
                params.iter().find(|p| p.name.as_ref() == name)
            }
            None => params.get(i),
        };
        let Some(param) = param else { continue };
        if !immediately_invoked
            .iter()
            .any(|n| n.as_ref() == param.name.as_ref())
        {
            continue;
        }
        let Some(value) = arg.value() else { continue };
        let thrown = closure_thrown_classes(ea.db, &ea.file, value);
        check_callee_throws(ea, ctx, &thrown, span, false);
    }
}

/// Classes a closure literal visibly throws (`throw new X`) outside a `try` that catches them.
fn closure_thrown_classes(
    db: &dyn crate::db::MirDatabase,
    file: &str,
    expr: &php_ast::owned::Expr,
) -> Vec<std::sync::Arc<str>> {
    use crate::ast_ext::NameResolveExt as _;
    use php_ast::owned::visitor::OwnedVisitor;
    use php_ast::owned::{Expr, ExprKind, Stmt, StmtKind};
    use std::ops::ControlFlow;

    struct ThrowScan<'a> {
        db: &'a dyn crate::db::MirDatabase,
        file: &'a str,
        caught: Vec<String>,
        thrown: Vec<std::sync::Arc<str>>,
    }
    impl ThrowScan<'_> {
        fn record(&mut self, thrown: &Expr) {
            let ExprKind::New(new) = &thrown.kind else {
                return;
            };
            let Some(class) = new.class.kind.resolve_name_ref(self.db, self.file) else {
                return;
            };
            if !crate::db::class_exists(self.db, &class)
                || self.caught.iter().any(|c| {
                    c.eq_ignore_ascii_case(&class)
                        || crate::db::extends_or_implements(self.db, &class, c)
                })
                || self.thrown.iter().any(|t| t.as_ref() == class)
            {
                return;
            }
            self.thrown.push(std::sync::Arc::from(class.as_str()));
        }
    }
    impl OwnedVisitor for ThrowScan<'_> {
        type Break = ();
        fn visit_stmt(&mut self, stmt: &Stmt) -> ControlFlow<()> {
            match &stmt.kind {
                StmtKind::Function(_)
                | StmtKind::Class(_)
                | StmtKind::Interface(_)
                | StmtKind::Trait(_)
                | StmtKind::Enum(_) => return ControlFlow::Continue(()),
                StmtKind::Throw(e) => self.record(e),
                StmtKind::TryCatch(tc) => {
                    let outer = self.caught.len();
                    for catch in tc.catches.iter() {
                        for ty in catch.types.iter() {
                            self.caught
                                .push(crate::ast_ext::resolve_ast_name(ty, self.db, self.file));
                        }
                    }
                    crate::recursion::walk_block(self, &tc.body)?;
                    self.caught.truncate(outer);
                    for catch in tc.catches.iter() {
                        crate::recursion::walk_block(self, &catch.body)?;
                    }
                    if let Some(finally) = &tc.finally {
                        crate::recursion::walk_block(self, finally)?;
                    }
                    return ControlFlow::Continue(());
                }
                _ => {}
            }
            crate::recursion::walk_stmt(self, stmt)
        }
        fn visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            match &expr.kind {
                ExprKind::Closure(_) | ExprKind::ArrowFunction(_) | ExprKind::AnonymousClass(_) => {
                    return ControlFlow::Continue(())
                }
                ExprKind::Throw(e) => self.record(e),
                _ => {}
            }
            crate::recursion::walk_expr(self, expr)
        }
    }

    let mut scan = ThrowScan {
        db,
        file,
        caught: Vec::new(),
        thrown: Vec::new(),
    };
    match &expr.kind {
        ExprKind::Closure(c) => {
            let _ = crate::recursion::walk_block(&mut scan, &c.body);
        }
        ExprKind::ArrowFunction(f) => {
            let _ = scan.visit_expr(&f.body);
        }
        _ => {}
    }
    scan.thrown
}

/// Whether an argument of type `ty` holds an object a callee could mutate.
pub(crate) fn arg_object_is_mutable(db: &dyn crate::db::MirDatabase, ty: &mir_types::Type) -> bool {
    ty.types.iter().any(|atom| match atom {
        mir_types::Atomic::TNamedObject { fqcn, .. }
        | mir_types::Atomic::TSelf { fqcn }
        | mir_types::Atomic::TStaticObject { fqcn }
        | mir_types::Atomic::TParent { fqcn } => {
            !crate::db::object_type_is_immutable(db, fqcn.as_ref())
        }
        _ => false,
    })
}

/// Resolve a declared parameter's own textual argument position at a call
/// site — the index into `arg_types` (built in call-site TEXTUAL order),
/// not the parameter's own DECLARED index. The two differ when a named
/// argument reorders the call, so `resolve_conditional_returns`'s call sites
/// (`@return ($x is T ? A : B)`) must not index `arg_types` by declared
/// position. Mirrors `narrowing/assertions.rs`'s `arg_for_param_index`.
pub(crate) fn resolve_named_arg_type_index(
    params: &[mir_codebase::definitions::DeclaredParam],
    call_args: &[php_ast::owned::Arg],
    param_index: usize,
) -> Option<usize> {
    let param_name = params.get(param_index)?.name.as_ref();
    if let Some(idx) = call_args.iter().position(|a| {
        a.name
            .as_ref()
            .is_some_and(|n| crate::parser::name_to_string_owned(n) == param_name)
    }) {
        return Some(idx);
    }
    call_args
        .iter()
        .enumerate()
        .filter(|(_, a)| a.name.is_none())
        .nth(param_index)
        .map(|(i, _)| i)
}

/// The type a conditional return's `$param` discriminates on: the call-site
/// argument, or its literal default when the argument is omitted.
pub(crate) fn conditional_param_type(
    db: &dyn crate::db::MirDatabase,
    self_fqcn: Option<&str>,
    params: &[mir_codebase::definitions::DeclaredParam],
    call_args: &[php_ast::owned::Arg],
    arg_types: &[mir_types::Type],
    param_name: &str,
) -> Option<mir_types::Type> {
    let idx = params.iter().position(|p| p.name.as_ref() == param_name)?;
    if let Some(arg_idx) = resolve_named_arg_type_index(params, call_args, idx) {
        return arg_types.get(arg_idx).cloned();
    }
    literal_default_type(db, &params[idx], self_fqcn)
}

/// The type of a `true`/`false`/`null`/integer/`self::CONST`/global constant parameter default;
/// `self_fqcn` is the class declaring the parameter.
pub(crate) fn literal_default_type(
    db: &dyn crate::db::MirDatabase,
    param: &mir_codebase::definitions::DeclaredParam,
    self_fqcn: Option<&str>,
) -> Option<mir_types::Type> {
    use mir_types::Atomic;
    let text = param.default_text.as_deref()?.trim();
    if let Some(name) = text
        .strip_prefix("self::")
        .or_else(|| text.strip_prefix("static::"))
    {
        let fqcn = crate::db::Fqcn::from_str(db, self_fqcn?);
        let (_, constant) = crate::db::find_class_constant_in_chain(db, fqcn, name)?;
        return single_literal(constant.literal_value.unwrap_or(constant.ty));
    }
    let global = text.trim_start_matches('\\');
    if global.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && global
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !matches!(
            global.to_ascii_lowercase().as_str(),
            "true" | "false" | "null"
        )
    {
        let ty = crate::db::find_global_constant(db, crate::db::Fqcn::from_str(db, global))?;
        return single_literal((*ty).clone());
    }
    let quoted = text
        .strip_prefix('\'')
        .and_then(|t| t.strip_suffix('\''))
        .filter(|t| !t.contains(['\'', '\\']));
    if let Some(s) = quoted {
        return Some(mir_types::Type::single(Atomic::TLiteralString(s.into())));
    }
    if matches!(text.to_ascii_lowercase().as_str(), "[]" | "array()") {
        return Some(mir_types::Type::single(Atomic::TKeyedArray {
            properties: std::sync::Arc::default(),
            is_open: false,
            is_list: true,
        }));
    }
    let atomic = match text.to_ascii_lowercase().as_str() {
        "true" => Atomic::TTrue,
        "false" => Atomic::TFalse,
        "null" => Atomic::TNull,
        text => Atomic::TLiteralInt(text.parse().ok()?),
    };
    Some(mir_types::Type::single(atomic))
}

fn single_literal(ty: mir_types::Type) -> Option<mir_types::Type> {
    use mir_types::Atomic;
    matches!(
        ty.types.as_slice(),
        [Atomic::TLiteralInt(_)
            | Atomic::TLiteralString(_)
            | Atomic::TTrue
            | Atomic::TFalse
            | Atomic::TNull]
    )
    .then_some(ty)
}

/// `@return ($this is X ? A : B)` / `@return ($param is X ? A : B)` /
/// `@return (T is X ? A : B)` where
/// `X` is a CLASS name: `Type::resolve_conditional_returns` alone can never
/// resolve this, even once the discriminator's argument type is looked up
/// correctly — it's purely structural (`mir-types` has no `db`, so no
/// ancestor walk) and its closed predicate set (null/true/false/string/
/// list/array/int/float/bool) has no arm for an object atom at all, so an
/// object-typed subject always falls through to "unresolvable, widen to
/// the union of both branches" regardless of the looked-up argument.
/// Pre-resolves exactly that one shape (a single top-level `TConditional`
/// atom whose subject and looked-up argument are both object-like) via
/// `subtype::is_subtype`, then defers to the existing structural resolver
/// for every other shape (scalar discriminant, non-single-atomic type,
/// nested conditionals in the chosen branch) unchanged.
pub(crate) fn resolve_conditional_return<F>(
    ty: mir_types::Type,
    db: &dyn crate::db::MirDatabase,
    templates: Option<&rustc_hash::FxHashMap<mir_types::Name, mir_types::Type>>,
    lookup: F,
) -> mir_types::Type
where
    F: Fn(&str) -> Option<mir_types::Type>,
{
    resolve_conditional_dyn(ty, db, templates, &lookup)
}

fn resolve_conditional_dyn(
    ty: mir_types::Type,
    db: &dyn crate::db::MirDatabase,
    templates: Option<&rustc_hash::FxHashMap<mir_types::Name, mir_types::Type>>,
    lookup: &dyn Fn(&str) -> Option<mir_types::Type>,
) -> mir_types::Type {
    let mut resolved = mir_types::Type::empty();
    resolved.from_docblock = ty.from_docblock;
    for atomic in ty.types {
        let mir_types::Atomic::TConditional { data } = &atomic else {
            resolved.add_type(resolve_conditional_type_args(atomic, db, templates, lookup));
            continue;
        };
        // A union argument takes the branch each of its members takes.
        if let Some(name) = &data.param_name {
            if let Some(arg) = lookup(name.as_ref()).filter(|t| t.types.len() > 1) {
                for member in arg.types {
                    let member = mir_types::Type::single(member);
                    let member_lookup = |n: &str| {
                        if n == name.as_ref() {
                            Some(member.clone())
                        } else {
                            lookup(n)
                        }
                    };
                    resolved.merge_with(&resolve_conditional_dyn(
                        mir_types::Type::single(atomic.clone()),
                        db,
                        templates,
                        &member_lookup,
                    ));
                }
                continue;
            }
        }
        match resolve_class_subject_branch(data, db, templates, lookup)
            .or_else(|| resolve_shape_subject_branch(data, db, templates, lookup))
        {
            Some(branch) => resolved.merge_with(&branch),
            None => resolved
                .merge_with(&mir_types::Type::single(atomic).resolve_conditional_returns(lookup)),
        }
    }
    crate::subtype::resolve_template_types(db, resolved)
}

/// Conditionals in generic args, as in `@return static<($keyBy is string ? array-key : TNewKey), TValue>`.
fn resolve_conditional_type_args(
    atomic: mir_types::Atomic,
    db: &dyn crate::db::MirDatabase,
    templates: Option<&rustc_hash::FxHashMap<mir_types::Name, mir_types::Type>>,
    lookup: &dyn Fn(&str) -> Option<mir_types::Type>,
) -> mir_types::Atomic {
    match atomic {
        mir_types::Atomic::TNamedObject { fqcn, type_params }
            if type_params.iter().any(|t| {
                t.types
                    .iter()
                    .any(|a| matches!(a, mir_types::Atomic::TConditional { .. }))
            }) =>
        {
            mir_types::Atomic::TNamedObject {
                fqcn,
                type_params: type_params
                    .iter()
                    .map(|t| resolve_conditional_dyn(t.clone(), db, templates, lookup))
                    .collect::<Vec<_>>()
                    .into(),
            }
        }
        other => other,
    }
}

/// The chosen branch of a conditional whose subject names a class, resolved through `is_subtype`.
fn resolve_class_subject_branch(
    data: &mir_types::atomic::ConditionalData,
    db: &dyn crate::db::MirDatabase,
    templates: Option<&rustc_hash::FxHashMap<mir_types::Name, mir_types::Type>>,
    lookup: &dyn Fn(&str) -> Option<mir_types::Type>,
) -> Option<mir_types::Type> {
    let subject = crate::subtype::canonical_enum_cases(db, &data.subject);
    if !subject.types.iter().any(is_object_like) {
        return None;
    }
    let param_name = data.param_name.as_ref()?;
    // `T is X`: `T` is a template, bound rather than a parameter.
    let arg_ty = lookup(param_name.as_ref())
        .or_else(|| templates.and_then(|t| t.get(param_name).cloned()))?;
    let arg_ty = crate::subtype::canonical_enum_cases(db, &arg_ty);
    let definite = |a: &mir_types::Atomic| is_object_like(a) || a.is_definitely_non_object();
    if arg_ty.types.is_empty() || !arg_ty.types.iter().all(definite) {
        return None;
    }
    let branch = if crate::subtype::is_subtype(db, &arg_ty, &subject) {
        data.if_true.clone()
    } else {
        let disjoint = arg_ty
            .types
            .iter()
            .all(|a| subject.types.iter().all(|s| provably_disjoint(db, a, s)));
        if !disjoint {
            return None;
        }
        data.if_false.clone()
    };
    Some(resolve_conditional_dyn(branch, db, templates, lookup))
}

/// The chosen branch of a conditional whose subject is a closed or open `array{...}` shape, as in
/// `($args is array{exit: false} ? void : never)`. Only a closed argument shape picks the false branch.
fn resolve_shape_subject_branch(
    data: &mir_types::atomic::ConditionalData,
    db: &dyn crate::db::MirDatabase,
    templates: Option<&rustc_hash::FxHashMap<mir_types::Name, mir_types::Type>>,
    lookup: &dyn Fn(&str) -> Option<mir_types::Type>,
) -> Option<mir_types::Type> {
    use mir_types::Atomic;
    let [Atomic::TKeyedArray {
        properties: subject,
        ..
    }] = data.subject.types.as_slice()
    else {
        return None;
    };
    let arg_ty = lookup(data.param_name.as_ref()?.as_ref())?;
    let [Atomic::TKeyedArray {
        properties: arg,
        is_open: false,
        ..
    }] = arg_ty.types.as_slice()
    else {
        return None;
    };
    let branch = if crate::subtype::is_subtype(db, &arg_ty, &data.subject) {
        data.if_true.clone()
    } else {
        let is_literal = |t: &mir_types::Type| {
            !t.types.is_empty()
                && t.types.iter().all(|a| {
                    matches!(
                        a,
                        Atomic::TLiteralInt(_)
                            | Atomic::TLiteralString(_)
                            | Atomic::TTrue
                            | Atomic::TFalse
                            | Atomic::TNull
                    )
                })
        };
        // A required subject key the argument lacks, or holds a literal outside the key's type.
        let mismatch = subject.iter().any(|(key, want)| {
            !want.optional
                && match arg.get(key) {
                    None => true,
                    Some(have) => {
                        !have.optional
                            && is_literal(&have.ty)
                            && is_literal(&want.ty)
                            && !crate::subtype::is_subtype(db, &have.ty, &want.ty)
                    }
                }
        });
        if !mismatch {
            return None;
        }
        data.if_false.clone()
    };
    Some(resolve_conditional_dyn(branch, db, templates, lookup))
}

fn is_object_like(a: &mir_types::Atomic) -> bool {
    matches!(a, mir_types::Atomic::TLiteralEnumCase { .. })
        || a.named_object_fqcn().is_some_and(|f| !f.contains("::"))
}

/// True when no value can be both `a` and `s`, given `a` is not a subtype of `s`.
/// Unknown or enum-vs-class pairs are not provably disjoint.
fn provably_disjoint(
    db: &dyn crate::db::MirDatabase,
    a: &mir_types::Atomic,
    s: &mir_types::Atomic,
) -> bool {
    use mir_types::Atomic;
    if let (Atomic::TLiteralEnumCase { .. }, Atomic::TLiteralEnumCase { .. }) = (a, s) {
        return a != s;
    }
    match (is_object_like(a), is_object_like(s)) {
        (true, false) => return s.is_definitely_non_object(),
        (false, true) => return a.is_definitely_non_object(),
        _ => {}
    }
    match (a, s) {
        (Atomic::TNull, Atomic::TNull) => return false,
        (Atomic::TNull, other) | (other, Atomic::TNull) => {
            return other.is_definitely_non_object() && !matches!(other, Atomic::TVoid);
        }
        _ => {}
    }
    let (Some(a), Some(s)) = (a.named_object_fqcn(), s.named_object_fqcn()) else {
        return false;
    };
    let kind = |f: &str| crate::db::class_kind(db, f);
    let (Some(ak), Some(sk)) = (kind(a), kind(s)) else {
        return false;
    };
    if a == s || crate::db::extends_or_implements(db, s, a) {
        return false;
    }
    // A subclass of a non-final class or interface may also implement an interface.
    crate::db::is_final(db, a)
        || crate::db::is_final(db, s)
        || !(ak.is_interface || sk.is_interface)
}

/// An assignment expression in argument position (`f($x = expr)`,
/// `->andReturn($mock = m::mock(...))`) has its value consumed by the call —
/// the write is used even if the variable is never read again.
pub(crate) fn consume_arg_assignment(
    expr: &php_ast::owned::Expr,
    ctx: &mut crate::flow_state::FlowState,
) {
    if let php_ast::owned::ExprKind::Assign(a) = &expr.kind {
        if let php_ast::owned::ExprKind::Variable(name) = &a.target.kind {
            let n = name.trim_start_matches('$');
            ctx.mark_read(mir_types::Name::from(n));
            ctx.mark_consumed(n);
        }
    }
}

/// Pre-mark variables passed to by-reference parameters as defined.
///
/// Passing an as-yet-undefined variable to an out-parameter (e.g. `&$matches`
/// in `preg_match`, or a user method's `&$out`) defines it, so it must not be
/// reported as `UndefinedVariable`. Variadic by-ref params (`&...$rest`) cover
/// every argument from their position onward. Must run before the arguments are
/// analyzed so the read side never sees the variable as undefined.
///
/// Binds each arg to its param the same way `call/args/counts.rs::check_counts`
/// does — honoring named arguments that reorder which param a given arg feeds
/// — rather than assuming `args[i]` always feeds `params[i]`. That fuller
/// binder can't be reused directly here since it needs each arg's inferred
/// type, which isn't available yet (premarking must run before args are
/// analyzed).
pub(crate) fn premark_byref_arg_vars(
    params: &[mir_codebase::definitions::DeclaredParam],
    args: &[php_ast::owned::Arg],
    ctx: &mut crate::flow_state::FlowState,
) {
    use php_ast::owned::ExprKind;

    fn premark_one(
        param: &mir_codebase::definitions::DeclaredParam,
        arg: &php_ast::owned::Arg,
        ctx: &mut crate::flow_state::FlowState,
    ) {
        if !param.is_byref {
            return;
        }
        let Some(value) = arg.value() else { return };
        if matches!(value.kind, ExprKind::ArrayAccess(_)) {
            crate::expr::helpers::vivify_reference_base(value, ctx);
        }
        if let ExprKind::Variable(name) = &value.kind {
            let var_name = name.trim_start_matches('$');
            if !ctx.var_is_defined(var_name) {
                // Prefer @param-out type if declared; fall back to declared
                // in-type, then mixed.
                let ty = param
                    .out_ty
                    .as_ref()
                    .or(param.ty.as_ref())
                    .map(|t| (**t).clone())
                    .unwrap_or_else(mir_types::Type::mixed);
                ctx.set_var(var_name, ty);
            }
        }
    }

    for_each_bound_arg(params, args, |param, arg| premark_one(param, arg, ctx));
}

/// Calls `f` with each argument and the param it feeds, honoring named
/// arguments and variadics; stops at a spread, which can't be bound statically.
pub(crate) fn for_each_bound_arg<'a>(
    params: &'a [mir_codebase::definitions::DeclaredParam],
    args: &'a [php_ast::owned::Arg],
    mut f: impl FnMut(&'a mir_codebase::definitions::DeclaredParam, &'a php_ast::owned::Arg),
) {
    let variadic_index = params.iter().position(|p| p.is_variadic);
    let max_positional = variadic_index.unwrap_or(params.len());
    let mut positional = 0usize;

    for arg in args {
        if arg.unpack() {
            break;
        }
        if let Some(name) = &arg.name {
            let name = crate::parser::name_to_string_owned(name);
            if let Some(param) = params.iter().find(|p| p.name.as_ref() == name) {
                f(param, arg);
            } else if let Some(vi) = variadic_index {
                f(&params[vi], arg);
            }
            continue;
        }
        let param = if positional < max_positional {
            params.get(positional)
        } else {
            variadic_index.map(|vi| &params[vi])
        };
        if let Some(param) = param {
            f(param, arg);
        }
        positional += 1;
    }
}

/// Taint the variables passed to a user callee's by-ref parameters with the source data it writes into them.
#[allow(clippy::too_many_arguments)]
pub(crate) fn taint_byref_outputs(
    ea: &crate::expr::ExpressionAnalyzer<'_>,
    ctx: &mut crate::flow_state::FlowState,
    params: &[mir_codebase::definitions::DeclaredParam],
    args: &[php_ast::owned::Arg],
    receiver: Option<&php_ast::owned::Expr>,
    location: impl Fn() -> Option<mir_types::Location>,
    reads_source: impl Fn() -> bool,
    summary: impl Fn() -> Option<crate::taint::TaintSummary>,
) {
    let args_tainted = !crate::taint::args_taint(args, ctx, ea.db, &ea.file).is_empty();
    for (i, param) in params.iter().enumerate() {
        if !param.is_byref || param.is_variadic {
            continue;
        }
        let Some(value) = resolve_named_arg_type_index(params, args, i)
            .and_then(|idx| args.get(idx))
            .and_then(|arg| arg.value())
        else {
            continue;
        };
        let held = match &value.kind {
            php_ast::owned::ExprKind::Variable(name) if i < crate::taint::MAX_TRACKED_PARAMS => {
                ctx.var_taint(name.as_ref())
            }
            _ => crate::taint::Taint::NONE,
        };
        let Some(output) = crate::taint::byref_output_taint(
            i,
            args_tainted || !held.is_empty(),
            &location,
            params,
            args,
            receiver,
            &reads_source,
            &summary,
            ctx,
            ea.db,
            &ea.file,
        ) else {
            continue;
        };
        let written = output.whole;
        match &value.kind {
            php_ast::owned::ExprKind::Variable(name) if output.keys.is_some() => {
                // Only some keys written: every other key keeps what it held, plus what was added.
                ctx.add_key_rest_taint(name.as_ref(), output.added);
                for (key, taint) in output.keys.into_iter().flatten() {
                    ctx.write_key_taint(name.as_ref(), Some(key), taint, true);
                }
            }
            php_ast::owned::ExprKind::Variable(name) => {
                // Nothing new written: keep what is known about the variable's keys.
                let unchanged = !held.is_empty() && written == held;
                if unchanged {
                    continue;
                }
                if held.difference(written).is_empty() {
                    ctx.taint_var(name.as_ref(), written);
                } else {
                    ctx.set_var_taint(name.as_ref(), written);
                }
            }
            php_ast::owned::ExprKind::StaticPropertyAccess(spa) => {
                if let Some((class, prop)) =
                    crate::expr::assignment::resolve_static_prop_target(spa, ctx, ea.db, &ea.file)
                {
                    ctx.taint_static_prop(&class, &prop, written);
                }
            }
            _ => {}
        }
    }
}

/// Type a by-ref argument holds after the call: `@param-out`, else the declared
/// param type (the callee may have written anything the type admits), else mixed.
pub(crate) fn byref_written_type(
    param: &mir_codebase::definitions::DeclaredParam,
) -> Option<mir_types::Type> {
    match (&param.out_ty, &param.ty) {
        (Some(out), _) => Some((**out).clone()),
        (None, _) if !param.is_byref => None,
        (None, Some(ty)) => Some((**ty).clone()),
        (None, None) => Some(mir_types::Type::mixed()),
    }
}

/// An array element passed by reference takes the type the param writes, like a variable does.
/// A property (or an element of one) passed by reference may be emptied, so it loses a
/// narrowed non-emptiness.
pub(crate) fn widen_byref_property(
    value: &php_ast::owned::Expr,
    ctx: &mut crate::flow_state::FlowState,
) {
    let mut base = value;
    while let php_ast::owned::ExprKind::ArrayAccess(aa) = &base.kind {
        base = &aa.array;
    }
    if let php_ast::owned::ExprKind::PropertyAccess(pa) = &base.kind {
        if let (Some(obj_key), Some(prop)) = (
            crate::narrowing::chained_prop_receiver_key(&pa.object),
            crate::expr::helpers::extract_string_from_expr(&pa.property),
        ) {
            if let Some(widened) = ctx
                .get_prop_refined(&obj_key, &prop)
                .map(|t| t.widen_non_empty())
            {
                ctx.set_prop_refined(&obj_key, &prop, widened);
            }
        }
    }
}

pub(crate) fn write_byref_element(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    ctx: &mut crate::flow_state::FlowState,
    value: &php_ast::owned::Expr,
    written: mir_types::Type,
) {
    if matches!(value.kind, php_ast::owned::ExprKind::ArrayAccess(_)) {
        ea.assign_to_target(value, written, ctx, value.span);
    }
}

/// True when `ty` still names an unbound template param.
pub(crate) fn has_unbound_template(ty: &mir_types::Type) -> bool {
    use mir_types::Atomic;
    ty.types.iter().any(|a| match a {
        Atomic::TTemplateParam { .. } => true,
        Atomic::TArray { key, value } | Atomic::TNonEmptyArray { key, value } => {
            has_unbound_template(key) || has_unbound_template(value)
        }
        Atomic::TList { value } | Atomic::TNonEmptyList { value } => has_unbound_template(value),
        Atomic::TNamedObject { type_params, .. } => type_params.iter().any(has_unbound_template),
        _ => false,
    })
}

// Reusable per-thread buffer for arg_types collection. The Option lets
// reentrant calls (foo(bar(baz()))) detect they can't borrow the same buffer
// and fall back to a fresh allocation.
thread_local! {
    pub(crate) static ARG_TYPES_BUF: std::cell::RefCell<Option<Vec<mir_types::Type>>> =
        const { std::cell::RefCell::new(Some(Vec::new())) };
}

/// Param types a callee passes to a closure bound to `param` (`callable(E)` /
/// `Closure(E)`), with `bindings` substituted.
pub(crate) fn callback_param_hints(
    ea: &crate::expr::ExpressionAnalyzer<'_>,
    param: &mir_codebase::definitions::DeclaredParam,
    bindings: &rustc_hash::FxHashMap<mir_types::Name, mir_types::Type>,
) -> Option<Vec<Option<mir_types::Type>>> {
    use mir_types::Atomic;
    let ty = param.ty.as_ref()?.substitute_templates(bindings);
    let mut callables = ty.types.iter().filter_map(|a| match a {
        Atomic::TCallable {
            params: Some(params),
            ..
        } => Some(&params[..]),
        Atomic::TClosure { data } => Some(&data.params[..]),
        _ => None,
    });
    let fn_params = callables.next()?;
    if callables.next().is_some() {
        return None;
    }
    Some(
        fn_params
            .iter()
            .map(|p| {
                p.ty.as_ref()
                    .map(|t| callable::resolve_enum_case_refs(&t.to_union(), ea))
            })
            .collect(),
    )
}
