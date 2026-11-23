//! Shared kernel for the narrowing submodules: expression-shape extractors,
//! property-refinement helpers, and small cross-cutting utilities used by
//! multiple narrowing arms.
use crate::ast_ext::ByteStringExt as _;
use crate::ast_ext::FunctionRefExt as _;
use crate::ast_ext::NameBareExt as _;
use crate::ast_ext::NameResolveExt as _;
use php_ast::ast::{AssignOp, BinaryOp, UnaryPrefixOp};
use php_ast::owned::ExprKind;

use mir_types::{Atomic, Name, Type};

use crate::db::MirDatabase;
use crate::flow_state::{FlagValue, FlowState, Guard, GuardKind};

use super::arrays::{
    collect_array_access_path, extract_count_arg, extract_count_static_prop_arg,
    narrow_array_count_comparison, narrow_prop_array_count_comparison,
    narrow_static_prop_array_count_comparison, ShapeBase,
};
use super::literals::{extract_int_literal, narrow_var_null};
use super::strings::{
    extract_strlen_arg, extract_strlen_static_prop_arg, narrow_prop_string_strlen_comparison,
    narrow_static_prop_string_strlen_comparison, narrow_string_strlen_comparison,
};

/// Apply a pre-computed narrowed type to a variable.
///
/// If `mark_diverges` is true and the narrowed type is empty (the current type
/// can never satisfy the constraint), the branch is marked unreachable.
pub(super) fn set_narrowed(
    ctx: &mut FlowState,
    name: &str,
    current: &Type,
    narrowed: Type,
    mark_diverges: bool,
) {
    if !narrowed.is_empty() {
        ctx.narrow_var(name, narrowed);
    } else if mark_diverges && !current.is_empty() && !current.is_mixed() {
        ctx.diverges = true;
    }
}

/// Resolve the current type of `$obj_var->prop`: an existing flow-state
/// refinement if one is already tracked, else the declared type looked up
/// through the object variable's own type (including `self`/`static`, and
/// falling back to `self_fqcn` for `$this`).
pub(crate) fn resolve_prop_current_type(
    ctx: &FlowState,
    obj_var: &str,
    prop: &str,
    db: &dyn MirDatabase,
    file: &str,
) -> Type {
    if let Some(refined) = ctx.get_prop_refined(obj_var, prop) {
        return refined.clone();
    }
    if prop.ends_with("()") {
        return resolve_method_call_current_type(ctx, obj_var, prop, db);
    }
    let obj_ty = prop_receiver_type(ctx, obj_var, db, file);
    // A union receiver's property is the union of each object's declared type.
    let mut found: Option<Type> = None;
    for atomic in &obj_ty.types {
        let fqcn = match atomic {
            mir_types::Atomic::TNamedObject { fqcn, .. }
            | mir_types::Atomic::TSelf { fqcn }
            | mir_types::Atomic::TStaticObject { fqcn }
            | mir_types::Atomic::TParent { fqcn } => fqcn,
            _ => continue,
        };
        let here = crate::db::Fqcn::from_str(db, fqcn.as_ref());
        if let Some(ty) = crate::db::find_property_in_chain(db, here, prop)
            .and_then(|(_, p_def)| p_def.ty.as_deref().cloned())
        {
            match &mut found {
                Some(acc) => acc.merge_with(&ty),
                None => found = Some(ty),
            }
        }
    }
    let mut prop_ty = found.unwrap_or_else(mir_types::Type::mixed);
    // Also try self_fqcn if obj_var is "this"
    if prop_ty.is_mixed() && obj_var == "this" {
        if let Some(fqcn) = ctx.self_fqcn.as_ref() {
            let resolved = crate::db::resolve_name(db, file, fqcn.as_ref());
            let here = crate::db::Fqcn::from_str(db, &resolved);
            if let Some((_, p_def)) = crate::db::find_property_in_chain(db, here, prop) {
                if let Some(ty) = p_def.ty.as_deref() {
                    prop_ty = ty.clone();
                }
            }
        }
    }
    prop_ty
}

/// Narrow a static property access `self::$prop`/`Class::$prop` by a null
/// check. `prop_refined` is keyed by FQCN here instead of a receiver
/// variable name — a FQCN string can never collide with a real PHP variable.
/// Resolve the current type of `self::$prop`/`static::$prop`/`Class::$prop`:
/// an existing flow-state refinement if one is already tracked, else the
/// declared type looked up through the class hierarchy. Static-property
/// counterpart of `resolve_prop_current_type`.
pub(crate) fn resolve_static_prop_current_type(
    ctx: &FlowState,
    fqcn: &str,
    prop: &str,
    db: &dyn MirDatabase,
) -> Type {
    if let Some(refined) = ctx.get_prop_refined(fqcn, prop) {
        return refined.clone();
    }
    let here = crate::db::Fqcn::from_str(db, fqcn);
    crate::db::find_property_in_chain(db, here, prop)
        .and_then(|(_, p)| p.ty.as_deref().cloned())
        .unwrap_or_else(mir_types::Type::mixed)
}

/// Applies a narrowed property type computed from `current`, mirroring
/// `set_narrowed`'s variable-side semantics for the property-refinement store.
pub(crate) fn apply_prop_narrowed(
    ctx: &mut FlowState,
    obj_var: &str,
    prop: &str,
    current: Type,
    narrowed: Type,
    mark_diverges: bool,
) {
    if !narrowed.is_empty() {
        if narrowed != current {
            ctx.set_prop_refined(obj_var, prop, narrowed);
        }
    } else if mark_diverges && !current.is_empty() && !current.is_mixed() {
        ctx.diverges = true;
    }
}

/// After proving `$obj->prop` equals a definite non-null literal value
/// (`proved_match`), the receiver itself must also be non-null: PHP 8 reads
/// `$obj->prop` on a null `$obj` as a warning, still evaluating to `null`
/// (same ambiguity as `narrow_nullsafe_prop_null`).
pub(crate) fn narrow_receiver_non_null_on_prop_match(
    ctx: &mut FlowState,
    obj_var: &str,
    proved_match: bool,
) {
    if proved_match {
        narrow_var_null(ctx, obj_var, false);
    }
}

/// `(base, prop)` of a one-property-hop receiver key (`this->cfg`); `None` for
/// a variable or a call-chain key.
fn split_prop_hop(key: &str) -> Option<(&str, &str)> {
    key.rsplit_once("->")
        .filter(|(_, prop)| !prop.ends_with("()"))
}

/// Type of a property-narrowing receiver key: a variable, a call chain, or a
/// property or literal-index path on those.
pub(crate) fn prop_receiver_type(
    ctx: &FlowState,
    key: &str,
    db: &dyn MirDatabase,
    file: &str,
) -> Type {
    if let Some((base, element)) = split_index_hop(key) {
        if let Some(refined) = ctx.get_prop_refined(base, element) {
            return refined.clone();
        }
        return literal_offset_type(&prop_receiver_type(ctx, base, db, file), element);
    }
    match split_prop_hop(key) {
        Some((base, prop)) => resolve_prop_current_type(ctx, base, prop, db, file),
        None => receiver_type(ctx, key, db),
    }
}

/// `(base, element)` of a receiver key ending in a literal-index hop
/// (`args[1]` → `("args", "[1]")`), the element in `element_access_key`'s form.
fn split_index_hop(key: &str) -> Option<(&str, &str)> {
    key.strip_suffix(']')?;
    let open = key.rfind('[')?;
    Some((&key[..open], &key[open..]))
}

/// The value type at a literal `[1]` / `['k']` element of an array type; `mixed` when unknown.
fn literal_offset_type(ty: &Type, element: &str) -> Type {
    use mir_types::atomic::ArrayKey;
    let inner = &element[1..element.len() - 1];
    let key = match inner.strip_prefix('\'').and_then(|k| k.strip_suffix('\'')) {
        Some(k) => ArrayKey::String(k.into()),
        None => match inner.parse::<i64>() {
            Ok(n) => ArrayKey::Int(n),
            Err(_) => return Type::mixed(),
        },
    };
    let mut result = Type::empty();
    for atomic in &ty.types {
        let value = match atomic {
            mir_types::Atomic::TKeyedArray { properties, .. } => {
                properties.get(&key).map(|p| p.ty.clone())
            }
            mir_types::Atomic::TList { value } | mir_types::Atomic::TNonEmptyList { value } => {
                Some((**value).clone())
            }
            mir_types::Atomic::TArray { value, .. }
            | mir_types::Atomic::TNonEmptyArray { value, .. } => Some((**value).clone()),
            _ => None,
        };
        match value {
            Some(v) => v.types.iter().for_each(|a| result.add_type(a.clone())),
            None => return Type::mixed(),
        }
    }
    if result.types.is_empty() {
        Type::mixed()
    } else {
        result
    }
}

/// Removes `null` from a receiver key: the variable, or the intermediate
/// property of a one-hop path.
pub(crate) fn narrow_receiver_non_null(
    ctx: &mut FlowState,
    key: &str,
    db: &dyn MirDatabase,
    file: &str,
) {
    let Some((base, prop)) = split_prop_hop(key) else {
        narrow_var_null(ctx, key, false);
        return;
    };
    let current = resolve_prop_current_type(ctx, base, prop, db, file);
    if !current.is_mixed() {
        let narrowed = current.remove_null();
        apply_prop_narrowed(ctx, base, prop, current, narrowed, false);
    }
}

/// Extract a fully-qualified class name from the first argument of
/// `class_exists()` / `interface_exists()` / `trait_exists()`.
///
/// Recognised forms:
/// - `\Foo\Bar::class` or `Foo\Bar::class` — resolved via `crate::db::resolve_name`
/// - `'Foo\Bar'` or `'Foo\\Bar'` — string literals
pub(crate) fn extract_class_fqcn_from_expr(
    expr: &php_ast::owned::Expr,
    self_fqcn: Option<&str>,
    static_fqcn: Option<&str>,
    parent_fqcn: Option<&str>,
    db: &dyn MirDatabase,
    file: &str,
) -> Option<std::sync::Arc<str>> {
    let expr = peel_parens(expr);
    match &expr.kind {
        // \Foo\Bar::class  or  Foo\Bar::class  (also self::class/static::class/parent::class)
        ExprKind::ClassConstAccess(cca) => {
            if let Some(id) = cca.class.kind.resolve_name_ref(db, file) {
                let member = match &cca.member.kind {
                    ExprKind::Identifier(s) => s.as_ref(),
                    _ => return None,
                };
                if member.eq_ignore_ascii_case("class") {
                    let fqcn = if id.eq_ignore_ascii_case("self") {
                        self_fqcn
                    } else if id.eq_ignore_ascii_case("static") {
                        static_fqcn.or(self_fqcn)
                    } else if id.eq_ignore_ascii_case("parent") {
                        parent_fqcn
                    } else {
                        Some(id.as_str())
                    };
                    return fqcn.map(std::sync::Arc::from);
                }
            }
            None
        }
        // 'Foo\Bar'  or  'Foo\\Bar'  or  'Foo'
        ExprKind::String(s) => {
            let name = s.as_str().trim_start_matches('\\');
            if !name.is_empty() {
                Some(std::sync::Arc::from(name))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Extract `(obj_var, prop_name)` from a simple `$var->prop` expression.
pub(crate) fn extract_prop_access(expr: &php_ast::owned::Expr) -> Option<(String, String)> {
    match &expr.kind {
        ExprKind::PropertyAccess(pa) => {
            let obj = extract_var_name(&pa.object)
                .map(str::to_owned)
                .or_else(|| method_chain_key(&pa.object))?;
            let prop = match &pa.property.kind {
                ExprKind::Identifier(s) => s.as_ref().to_string(),
                _ => return None,
            };
            Some((obj, prop))
        }
        ExprKind::MethodCall(call) if call.args.is_empty() => {
            let obj = extract_var_name(&call.object)
                .map(str::to_owned)
                .or_else(|| method_chain_key(&call.object))?;
            let ExprKind::Identifier(name) = &call.method.kind else {
                return None;
            };
            Some((obj, method_call_key(name)))
        }
        ExprKind::Parenthesized(inner) => extract_prop_access(inner),
        _ => None,
    }
}

/// `prop_refined` key for a zero-arg method call; `()` keeps it disjoint from property names.
pub(crate) fn method_call_key(method: &str) -> String {
    format!("{}()", method.to_ascii_lowercase())
}

/// Key for a chain of zero-arg method calls on a variable (`$a->b()->c()` →
/// `a->b()->c()`). Whether repeated calls are interchangeable is
/// [`receiver_key_is_stable`]'s call, made where a refinement is read.
pub(crate) fn method_chain_key(expr: &php_ast::owned::Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::MethodCall(call) if call.args.is_empty() => {
            let ExprKind::Identifier(name) = &call.method.kind else {
                return None;
            };
            let base = extract_var_name(&call.object)
                .map(str::to_owned)
                .or_else(|| method_chain_key(&call.object))?;
            Some(format!("{base}->{}", method_call_key(name)))
        }
        ExprKind::Parenthesized(inner) => method_chain_key(inner),
        _ => None,
    }
}

/// `prop_refined` receiver key of a method call's object: the variable, or a
/// call chain.
pub(crate) fn memoized_receiver_key(expr: &php_ast::owned::Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::Variable(name) => Some(name.to_string()),
        _ => method_chain_key(expr),
    }
}

/// Whether every call in `key`'s chain is pure, mutation-free or memoized, so
/// a refinement recorded under `key` still describes a repeated evaluation.
pub(crate) fn receiver_key_is_stable(ctx: &FlowState, key: &str, db: &dyn MirDatabase) -> bool {
    if let Some((base, _)) = split_index_hop(key) {
        return receiver_key_is_stable(ctx, base, db);
    }
    match key.rsplit_once("->") {
        Some((base, call)) if call.ends_with("()") => {
            stable_method_return(ctx, base, call, db).is_some()
                && receiver_key_is_stable(ctx, base, db)
        }
        Some((base, _)) => receiver_key_is_stable(ctx, base, db),
        None => true,
    }
}

/// Type of a narrowing receiver key: a variable, or a memoized call chain
/// resolved through the declared return types.
fn receiver_type(ctx: &FlowState, key: &str, db: &dyn MirDatabase) -> Type {
    match key.rsplit_once("->") {
        Some((base, call)) if call.ends_with("()") => ctx
            .get_prop_refined(base, call)
            .cloned()
            .unwrap_or_else(|| resolve_method_call_current_type(ctx, base, call, db)),
        _ => ctx.get_var(key),
    }
}

/// Declared return type of `$obj_var->method()` with a single concrete receiver class, or `mixed`
/// when repeated calls aren't provably equal (mutation-free, or memoized) or the type isn't
/// receiver-independent.
fn resolve_method_call_current_type(
    ctx: &FlowState,
    obj_var: &str,
    key: &str,
    db: &dyn MirDatabase,
) -> Type {
    stable_method_return(ctx, obj_var, key, db).unwrap_or_else(Type::mixed)
}

/// Declared return type of `$obj_var->method()` when repeated calls are provably equal
/// (`None` otherwise); see [`resolve_method_call_current_type`].
fn stable_method_return(
    ctx: &FlowState,
    obj_var: &str,
    key: &str,
    db: &dyn MirDatabase,
) -> Option<Type> {
    let method = key.trim_end_matches("()");
    let obj_ty = receiver_type(ctx, obj_var, db);
    let [Atomic::TNamedObject { fqcn, .. }] = obj_ty.types.as_slice() else {
        return None;
    };
    let resolved = crate::call::method::resolve_method_from_db(
        db,
        &std::sync::Arc::from(fqcn.as_ref()),
        method,
    )?;
    let receiver_independent = resolved.template_params.is_empty()
        && resolved.return_ty_raw.types.iter().all(|a| match a {
            Atomic::TNamedObject { type_params, .. } => type_params.is_empty(),
            Atomic::TSelf { .. }
            | Atomic::TStaticObject { .. }
            | Atomic::TParent { .. }
            | Atomic::TTemplateParam { .. }
            | Atomic::TConditional { .. } => false,
            _ => true,
        });
    if resolved.is_static || !call_result_is_memoizable(&resolved, db) || !receiver_independent {
        return None;
    }
    Some(resolved.return_ty_raw)
}

/// Whether repeated zero-arg calls of `resolved` on an unchanged receiver return the same value.
pub(crate) fn call_result_is_memoizable(
    resolved: &crate::call::method::ResolvedMethod,
    db: &dyn MirDatabase,
) -> bool {
    resolved.is_pure
        || resolved.is_mutation_free
        || db.memoize_method_call_results()
        || crate::db::method_is_immutable_class_member(
            db,
            resolved.owner_fqcn.as_ref(),
            resolved.name.as_ref(),
        )
}

/// Like `extract_prop_access`, but only matches the nullsafe (`?->`) form.
/// Kept as a separate matcher purely to distinguish the two operators in the
/// AST — both are narrowed by the same logic (`narrow_nullsafe_prop_null`),
/// since a plain `->` on a null receiver also evaluates to `null` in PHP 8
/// (a warning, not a fatal error), same as `?->`'s short-circuit.
pub(super) fn extract_nullsafe_prop_access(
    expr: &php_ast::owned::Expr,
) -> Option<(String, String)> {
    match &expr.kind {
        ExprKind::NullsafePropertyAccess(pa) => {
            let obj = extract_var_name(&pa.object)
                .map(str::to_owned)
                .or_else(|| method_chain_key(&pa.object))?;
            let prop = match &pa.property.kind {
                ExprKind::Identifier(s) => s.as_ref().to_string(),
                _ => return None,
            };
            Some((obj, prop))
        }
        ExprKind::Parenthesized(inner) => extract_nullsafe_prop_access(inner),
        _ => None,
    }
}

/// `extract_prop_access`, but also accepts the nullsafe (`?->`) form —
/// for arms that don't need to distinguish the two operators (a plain
/// `->` on a null receiver also evaluates to null in PHP 8, same as
/// `?->`'s short-circuit, so most literal-comparison narrowing arms
/// should treat both identically).
pub(crate) fn extract_any_prop_access(expr: &php_ast::owned::Expr) -> Option<(String, String)> {
    extract_nullsafe_prop_access(expr).or_else(|| extract_prop_access(expr))
}

/// Compute `prop_refined`'s "object" key component for a property-access
/// receiver expression: a variable, a zero-arg method chain, or a property
/// chain of any depth on those (`$this->a->b` encodes as `"this->a->b"`).
/// `prop_refined` is a flat `(Name, Name)` map keyed by receiver+property, not
/// a real path; the synthetic multi-hop string key (mirroring
/// `extract_expr_guard_key`'s own synthetic-key precedent) lets a chain reuse
/// the same map, and invalidating `"a->"` drops every chain rooted at `$a`.
/// A literal-index hop encodes as `"args[1]"`.
pub(crate) fn chained_prop_receiver_key(object_expr: &php_ast::owned::Expr) -> Option<String> {
    match &object_expr.kind {
        ExprKind::Variable(name) => Some(name.to_string()),
        ExprKind::MethodCall(_) => method_chain_key(object_expr),
        ExprKind::PropertyAccess(inner_pa) | ExprKind::NullsafePropertyAccess(inner_pa) => {
            let base = chained_prop_receiver_key(&inner_pa.object)?;
            let mid_prop = match &inner_pa.property.kind {
                ExprKind::Identifier(s) => s.as_ref(),
                _ => return None,
            };
            Some(format!("{base}->{mid_prop}"))
        }
        ExprKind::ArrayAccess(aa) => {
            let element = match &aa.index.as_ref()?.kind {
                ExprKind::Int(n) => format!("[{n}]"),
                ExprKind::String(s) if !s.as_str().contains(['[', ']', '\'']) => {
                    format!("['{}']", s.as_str())
                }
                _ => return None,
            };
            Some(format!(
                "{}{element}",
                chained_prop_receiver_key(&aa.array)?
            ))
        }
        _ => None,
    }
}

/// `extract_any_prop_access`, plus the one-more-hop `$this->a->b` form.
pub(crate) fn extract_prop_path_access(expr: &php_ast::owned::Expr) -> Option<(String, String)> {
    extract_any_prop_access(expr).or_else(|| extract_chained_prop_access(expr))
}

/// Like `extract_any_prop_access`, but also accepts one more receiver hop
/// via `chained_prop_receiver_key` (`$this->a->b` encodes as
/// `("this->a", "b")` instead of returning `None`).
pub(crate) fn extract_chained_prop_access(expr: &php_ast::owned::Expr) -> Option<(String, String)> {
    let pa = match &expr.kind {
        ExprKind::PropertyAccess(pa) | ExprKind::NullsafePropertyAccess(pa) => pa,
        ExprKind::Parenthesized(inner) => return extract_chained_prop_access(inner),
        _ => return None,
    };
    let prop = match &pa.property.kind {
        ExprKind::Identifier(s) => s.as_ref().to_string(),
        _ => return None,
    };
    let obj_key = chained_prop_receiver_key(&pa.object)?;
    Some((obj_key, prop))
}

/// Extract `(fqcn, prop_name)` from a `self::$prop` / `static::$prop` /
/// `parent::$prop` / `ClassName::$prop` expression, resolving relative
/// keywords through the current `FlowState`.
pub(crate) fn extract_static_prop_access(
    expr: &php_ast::owned::Expr,
    ctx: &FlowState,
    db: &dyn MirDatabase,
    file: &str,
) -> Option<(std::sync::Arc<str>, String)> {
    extract_static_prop_access_parts(
        expr,
        db,
        file,
        ctx.self_fqcn.as_deref(),
        ctx.static_fqcn.as_deref(),
        ctx.parent_fqcn.as_deref(),
    )
}

/// Same resolution logic as `extract_static_prop_access`, parameterized on
/// the three relative-keyword FQCNs directly instead of a full `FlowState`
/// borrow — used by the OR-disjunct collector helpers (`collect_static_prop_instanceof`,
/// `extract_type_fn_check_static_prop`), which precompute these once before
/// looping so they don't need to hold a `FlowState` reference alongside a
/// later `&mut FlowState` use in the same function.
pub(super) fn extract_static_prop_access_parts(
    expr: &php_ast::owned::Expr,
    db: &dyn MirDatabase,
    file: &str,
    self_fqcn: Option<&str>,
    static_fqcn: Option<&str>,
    parent_fqcn: Option<&str>,
) -> Option<(std::sync::Arc<str>, String)> {
    match &expr.kind {
        ExprKind::StaticPropertyAccess(spa) => {
            let resolved = spa.class.kind.resolve_name_ref(db, file)?;
            let fqcn = match resolved.as_str() {
                "self" | "static" => std::sync::Arc::from(self_fqcn.or(static_fqcn)?),
                "parent" => std::sync::Arc::from(parent_fqcn?),
                s => std::sync::Arc::from(s),
            };
            let prop = match &spa.member.kind {
                ExprKind::Variable(name) | ExprKind::Identifier(name) => {
                    name.trim_start_matches('$').to_string()
                }
                _ => return None,
            };
            Some((fqcn, prop))
        }
        ExprKind::Parenthesized(inner) => {
            extract_static_prop_access_parts(inner, db, file, self_fqcn, static_fqcn, parent_fqcn)
        }
        _ => None,
    }
}

/// The array access beneath one or more `->`/`?->` hops: `$a['k']->p->q` →
/// `$a['k']`. `None` when the expression has no property hop or no array
/// access under it.
pub(super) fn array_access_under_prop_hops(
    expr: &php_ast::owned::Expr,
) -> Option<&php_ast::owned::Expr> {
    let mut cur = expr;
    let mut hopped = false;
    loop {
        match &cur.kind {
            ExprKind::PropertyAccess(pa) | ExprKind::NullsafePropertyAccess(pa) => {
                hopped = true;
                cur = &pa.object;
            }
            ExprKind::Parenthesized(inner) => cur = inner,
            ExprKind::ArrayAccess(_) if hopped => return Some(cur),
            _ => return None,
        }
    }
}

/// The guard that holds when `expr` evaluates to `is_true`, for conditions on a plain variable.
pub(crate) fn established_guard(expr: &php_ast::owned::Expr, is_true: bool) -> Option<Guard> {
    // An element with a literal key is keyed as `a[k]`, which a write to `$a` drops; a
    // property as `a->p`, which a write to it or to `$a` or a call on `$a` drops.
    let plain_var = |e: &php_ast::owned::Expr| match &strip_parens(e).kind {
        ExprKind::Variable(v) => Some(Name::from(&**v)),
        ExprKind::PropertyAccess(_) => {
            let (obj, prop) = extract_prop_access(e)?;
            (!obj.contains("->") && !prop.ends_with("()"))
                .then(|| Name::from(format!("{obj}->{prop}").as_str()))
        }
        ExprKind::ArrayAccess(aa) => {
            let ExprKind::Variable(base) = &aa.array.kind else {
                return None;
            };
            let key = crate::expr::literal_key_name(aa.index.as_ref())?;
            Some(Name::from(format!("{base}[{key}]").as_str()))
        }
        _ => None,
    };
    let (truthiness, falsiness) = if is_true {
        (GuardKind::Truthy, GuardKind::Falsy)
    } else {
        (GuardKind::Falsy, GuardKind::Truthy)
    };
    let (var, kind) = match &expr.kind {
        ExprKind::Parenthesized(inner) => return established_guard(inner, is_true),
        ExprKind::UnaryPrefix(u) if u.op == UnaryPrefixOp::BooleanNot => {
            return established_guard(&u.operand, !is_true)
        }
        ExprKind::Variable(_) | ExprKind::ArrayAccess(_) | ExprKind::PropertyAccess(_) => {
            (plain_var(expr)?, truthiness)
        }
        ExprKind::Empty(inner) => (plain_var(inner)?, falsiness),
        ExprKind::Assign(a) if a.op == AssignOp::Assign && !a.by_ref => {
            (plain_var(&a.target)?, truthiness)
        }
        ExprKind::Isset(vars) if is_true && vars.len() == 1 => {
            (plain_var(&vars[0])?, GuardKind::NotNull)
        }
        ExprKind::Binary(b) if matches!(b.op, BinaryOp::Identical | BinaryOp::NotIdentical) => {
            let holds = (b.op == BinaryOp::NotIdentical) != is_true;
            let (var_side, lit_side) =
                match (&strip_parens(&b.left).kind, &strip_parens(&b.right).kind) {
                    (
                        ExprKind::Variable(_)
                        | ExprKind::ArrayAccess(_)
                        | ExprKind::PropertyAccess(_),
                        _,
                    ) => (&b.left, &b.right),
                    (
                        _,
                        ExprKind::Variable(_)
                        | ExprKind::ArrayAccess(_)
                        | ExprKind::PropertyAccess(_),
                    ) => (&b.right, &b.left),
                    _ => return None,
                };
            let kind = match &strip_parens(lit_side).kind {
                ExprKind::Null if !holds => GuardKind::NotNull,
                ExprKind::String(s) if holds => {
                    GuardKind::Identical(FlagValue::Str(Name::from(&*s.to_text())))
                }
                ExprKind::String(s) => {
                    GuardKind::NotIdentical(FlagValue::Str(Name::from(&*s.to_text())))
                }
                ExprKind::Int(n) if holds => GuardKind::Identical(FlagValue::Int(*n)),
                ExprKind::Int(n) => GuardKind::NotIdentical(FlagValue::Int(*n)),
                ExprKind::Bool(true) if holds => GuardKind::Identical(FlagValue::True),
                ExprKind::Bool(false) if holds => GuardKind::Identical(FlagValue::False),
                _ => return None,
            };
            (plain_var(var_side)?, kind)
        }
        // `count($v) > n`, `count($v) >= n`, `n < count($v)`
        ExprKind::Binary(b)
            if is_true
                && matches!(
                    b.op,
                    BinaryOp::Greater
                        | BinaryOp::GreaterOrEqual
                        | BinaryOp::Less
                        | BinaryOp::LessOrEqual
                ) =>
        {
            let (count, n, inclusive) = match b.op {
                BinaryOp::Greater => (&b.left, &b.right, false),
                BinaryOp::GreaterOrEqual => (&b.left, &b.right, true),
                BinaryOp::Less => (&b.right, &b.left, false),
                _ => (&b.right, &b.left, true),
            };
            let n = super::literals::extract_int_literal(n)?;
            let var = match extract_count_arg(count)? {
                ScalarArgTarget::Var(v) => Name::from(v.trim_start_matches('$')),
                ScalarArgTarget::Prop(obj, prop) => {
                    Name::from(format!("{}->{prop}", obj.trim_start_matches('$')).as_str())
                }
            };
            (
                var,
                GuardKind::CountAbove(if inclusive { n - 1 } else { n }),
            )
        }
        _ => return None,
    };
    Some(Guard {
        var,
        kind,
        from_flag: false,
    })
}

fn strip_parens(mut e: &php_ast::owned::Expr) -> &php_ast::owned::Expr {
    while let ExprKind::Parenthesized(inner) = &e.kind {
        e = inner;
    }
    e
}

pub(super) fn extract_var_name(expr: &php_ast::owned::Expr) -> Option<&str> {
    match &expr.kind {
        ExprKind::Variable(name) => Some(name),
        ExprKind::Parenthesized(inner) => extract_var_name(inner),
        // is_null($x = expr) / is_string($x ??= expr) — narrow the assigned variable, not the RHS
        ExprKind::Assign(a) if matches!(a.op, AssignOp::Assign | AssignOp::Coalesce) => {
            extract_var_name(&a.target)
        }
        _ => None,
    }
}

/// Extract a compact key for simple expressions used as the first arg of
/// `method_exists`/`property_exists`. Supports `$var` → `"var"`,
/// `$var->prop` → `"var->prop"` (depth-1 only), `Foo::class` and `'Foo'`
/// literals → the resolved FQCN prefixed `"cls:"` (the two class-name forms
/// are interchangeable and register the same key; `cls:` is disjoint from the
/// variable-key namespace, so a variable named e.g. `Foo` can never collide
/// with a class-name guard). Returns `None` for anything more complex so we
/// don't risk false-positive suppression.
pub(crate) fn extract_expr_guard_key(
    expr: &php_ast::owned::Expr,
    ctx: &FlowState,
    db: &dyn MirDatabase,
    file: &str,
) -> Option<std::sync::Arc<str>> {
    match &expr.kind {
        ExprKind::Variable(name) => Some(std::sync::Arc::from(&**name)),
        ExprKind::Parenthesized(inner) => extract_expr_guard_key(inner, ctx, db, file),
        ExprKind::PropertyAccess(pa) => {
            let base = extract_var_name(&pa.object)?;
            let prop = match &pa.property.kind {
                ExprKind::Identifier(s) => s.as_ref(),
                ExprKind::Variable(s) => &**s,
                _ => return None,
            };
            Some(std::sync::Arc::from(format!("{base}->{prop}").as_str()))
        }
        ExprKind::StaticPropertyAccess(_) => {
            let (fqcn, prop) = extract_static_prop_access(expr, ctx, db, file)?;
            Some(std::sync::Arc::from(
                format!("static:{fqcn}::{prop}").as_str(),
            ))
        }
        ExprKind::ClassConstAccess(cca) => {
            let ExprKind::Identifier(member) = &cca.member.kind else {
                return None;
            };
            if !member.eq_ignore_ascii_case("class") {
                return None;
            }
            let resolved = cca.class.kind.resolve_name_ref(db, file)?;
            Some(std::sync::Arc::from(format!("cls:{resolved}").as_str()))
        }
        // 'Foo\Bar' — a class name as a string literal (the form
        // method_exists()/property_exists() take when the object can't be
        // named as an expression); it registers the same `cls:` key as `Foo::class`.
        ExprKind::String(s) => {
            let resolved = crate::util::runtime_class_name(s.as_str());
            Some(std::sync::Arc::from(format!("cls:{resolved}").as_str()))
        }
        _ => None,
    }
}

/// The subject of a `match`/`switch` statement, whichever receiver shape it
/// is — used to narrow each arm's context by intersecting the subject's
/// type with that arm's condition type, same as a plain variable subject
/// already did (a property/static-property subject is just as valid a
/// narrowing target).
pub(crate) enum MatchSubject {
    Var(String),
    Prop(String, String),
    Static(std::sync::Arc<str>, String),
    ShapePath(ShapeBase, Vec<mir_types::atomic::ArrayKey>),
}

impl MatchSubject {
    pub(crate) fn extract(
        expr: &php_ast::owned::Expr,
        ctx: &FlowState,
        db: &dyn MirDatabase,
        file: &str,
    ) -> Option<Self> {
        if let Some(name) = extract_var_name(expr) {
            return Some(MatchSubject::Var(name.to_owned()));
        }
        if let Some((obj, prop)) = extract_prop_access(expr) {
            return Some(MatchSubject::Prop(obj, prop));
        }
        if let Some((base, path)) = collect_array_access_path(expr, ctx, db, file) {
            return Some(MatchSubject::ShapePath(base, path));
        }
        extract_static_prop_access(expr, ctx, db, file)
            .map(|(fqcn, prop)| MatchSubject::Static(fqcn, prop))
    }
}

pub(super) fn extract_null_coalesce(
    expr: &php_ast::owned::Expr,
) -> Option<&php_ast::owned::NullCoalesceExpr> {
    match &expr.kind {
        ExprKind::NullCoalesce(nc) => Some(nc),
        ExprKind::Parenthesized(inner) => extract_null_coalesce(inner),
        _ => None,
    }
}

pub(super) fn same_literal(a: &php_ast::owned::Expr, b: &php_ast::owned::Expr) -> bool {
    let a = peel_parens(a);
    let b = peel_parens(b);
    match (&a.kind, &b.kind) {
        (ExprKind::Null, ExprKind::Null) => true,
        (ExprKind::Bool(a), ExprKind::Bool(b)) => a == b,
        (ExprKind::Int(a), ExprKind::Int(b)) => a == b,
        (ExprKind::String(a), ExprKind::String(b)) => a == b,
        _ => false,
    }
}

/// Records `$is = $x instanceof C` (or `is_string($x)`, `null !== $x`) for a later `if ($is)`.
pub(crate) fn store_check_assignment(
    a: &php_ast::owned::AssignExpr,
    ctx: &mut FlowState,
    db: &dyn MirDatabase,
    file: &str,
) {
    if a.by_ref {
        if let ExprKind::Variable(subject) = &peel_parens(&a.value).kind {
            ctx.drop_stored_checks_on(subject);
        }
        return;
    }
    if a.op != AssignOp::Assign {
        return;
    }
    let (ExprKind::Variable(var), value) = (&a.target.kind, peel_parens(&a.value)) else {
        return;
    };
    let scope = crate::taint_guard::GuardScope {
        ctx: &*ctx,
        db,
        file,
    };
    if let Some(subject) = checked_variable(value).or_else(|| taint_guarded_variable(value, scope))
    {
        if subject != var.as_ref() {
            ctx.store_check(var, subject, value);
        }
    }
}

fn taint_guarded_variable<'e>(
    check: &'e php_ast::owned::Expr,
    scope: crate::taint_guard::GuardScope<'_>,
) -> Option<&'e str> {
    use crate::taint_guard::{guarded_unless_flag, guarded_when, Guarded};
    // Replaying a stored class check would also narrow the type, which `checked_variable` leaves alone.
    if is_class_check(check) {
        return None;
    }
    match guarded_when(check, true, scope)
        .or_else(|| guarded_when(check, false, scope))
        .or_else(|| guarded_unless_flag(check, true, scope))
        .or_else(|| guarded_unless_flag(check, false, scope))?
        .0
    {
        Guarded::Var(var) | Guarded::Element { var, .. } => Some(var),
        Guarded::CliServerArray | Guarded::Prop(_) => None,
    }
}

/// `is_a(...)` or `is_subclass_of(...)`, possibly negated or joined with `&&`/`||`.
fn is_class_check(check: &php_ast::owned::Expr) -> bool {
    match &peel_parens(check).kind {
        ExprKind::FunctionCall(call) => call.name.kind.name_bare().is_some_and(|n| {
            n.eq_ignore_ascii_case("is_a") || n.eq_ignore_ascii_case("is_subclass_of")
        }),
        ExprKind::UnaryPrefix(u) => is_class_check(&u.operand),
        ExprKind::Binary(b) => is_class_check(&b.left) || is_class_check(&b.right),
        _ => false,
    }
}

fn checked_variable(check: &php_ast::owned::Expr) -> Option<&str> {
    match &check.kind {
        ExprKind::Binary(b) if b.op == BinaryOp::Instanceof => {
            extract_var_name(peel_parens(&b.left))
        }
        ExprKind::Binary(b) if matches!(b.op, BinaryOp::Identical | BinaryOp::NotIdentical) => {
            match (&peel_parens(&b.left).kind, &peel_parens(&b.right).kind) {
                (ExprKind::Null, _) => extract_var_name(peel_parens(&b.right)),
                (_, ExprKind::Null) => extract_var_name(peel_parens(&b.left)),
                _ => None,
            }
        }
        ExprKind::FunctionCall(call) if call.args.len() == 1 => {
            let bare = call.name.kind.name_bare()?;
            if !bare.get(..3)?.eq_ignore_ascii_case("is_") {
                return None;
            }
            extract_var_name(peel_parens(call.args[0].value()?))
        }
        _ => None,
    }
}

pub(super) fn peel_parens(expr: &php_ast::owned::Expr) -> &php_ast::owned::Expr {
    match &expr.kind {
        ExprKind::Parenthesized(inner) => peel_parens(inner),
        _ => expr,
    }
}

/// The class an `instanceof` / `X::class` operand names, resolved; `static` is `self_fqcn`, its
/// late-static-binding lower bound (as `Atomic::TStaticObject` approximates it elsewhere).
pub(super) fn extract_class_name(
    expr: &php_ast::owned::Expr,
    self_fqcn: Option<&str>,
    parent_fqcn: Option<&str>,
    db: &dyn MirDatabase,
    file: &str,
) -> Option<String> {
    match &expr.kind {
        ExprKind::Name(n) => match (n.kind, n.as_str()) {
            (php_ast::ast::NameKind::Unqualified, only)
                if only.eq_ignore_ascii_case("self") || only.eq_ignore_ascii_case("static") =>
            {
                self_fqcn.map(|s| s.to_string())
            }
            (php_ast::ast::NameKind::Unqualified, only) if only.eq_ignore_ascii_case("parent") => {
                parent_fqcn.map(|s| s.to_string())
            }
            (php_ast::ast::NameKind::Error, _) => None,
            _ => Some(crate::ast_ext::resolve_ast_name(n, db, file)),
        },
        ExprKind::Variable(name) if &**name == "this" => self_fqcn.map(|s| s.to_string()),
        ExprKind::Variable(_) => None, // dynamic class — can't narrow
        _ => None,
    }
}

/// Promote variables that were assigned as side effects of evaluating `expr`.
///
/// Called when we know `expr` was definitely evaluated (e.g., from the true-branch
/// of `&&` or the false-branch of `||`). Promotes variables that are in
/// `possibly_assigned_vars` up to `assigned_vars` if they appear as assignment
/// targets inside `expr`.
///
/// Conservative for internal short-circuit operators: only recurses into the
/// guaranteed-evaluated side (LHS) of nested `&&`/`||` sub-expressions, since
/// we cannot know whether the RHS of those was reached.
pub(crate) fn promote_assignment_effects(
    expr: &php_ast::owned::Expr,
    ctx: &mut FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) {
    match &expr.kind {
        ExprKind::Assign(a) => {
            if let Some(var_name) = extract_var_name(&a.target) {
                let sym = mir_types::Name::from(var_name);
                if ctx.possibly_assigned_vars.contains(&sym) {
                    let ty = ctx.get_var(var_name);
                    ctx.narrow_var(var_name, ty);
                    std::sync::Arc::make_mut(&mut ctx.possibly_assigned_vars).remove(&sym);
                }
            }
            promote_assignment_effects(&a.value, ctx, db, file);
        }
        ExprKind::UnaryPrefix(u) => {
            promote_assignment_effects(&u.operand, ctx, db, file);
        }
        ExprKind::FunctionCall(call) => {
            if has_possibly_assigned_arg(&call.args, ctx) {
                if let Some(func) = call
                    .name
                    .kind
                    .function_ref(db, file)
                    .and_then(|name| name.find(db, file).map(|(_, f)| f))
                {
                    promote_byref_args(&func.params, &call.args, ctx);
                }
            }
            for arg in call.args.iter() {
                if let Some(value) = arg.value() {
                    promote_assignment_effects(value, ctx, db, file);
                }
            }
        }
        ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) => {
            promote_assignment_effects(&mc.object, ctx, db, file);
            // A nullsafe call on null skips its arguments, so its out-params stay unset.
            if matches!(expr.kind, ExprKind::MethodCall(_)) {
                if let ExprKind::Identifier(method_name) = &mc.method.kind {
                    if has_possibly_assigned_arg(&mc.args, ctx) {
                        let method = super::assertions::method_call_receiver_fqcn(
                            &mc.object,
                            ctx,
                            db,
                            file,
                            method_name.as_ref(),
                        )
                        .and_then(|fqcn| find_method(db, &fqcn, method_name.as_ref()));
                        if let Some(method) = method {
                            promote_byref_args(&method.params, &mc.args, ctx);
                        }
                    }
                }
            }
            for arg in mc.args.iter() {
                if let Some(value) = arg.value() {
                    promote_assignment_effects(value, ctx, db, file);
                }
            }
        }
        ExprKind::StaticMethodCall(smc) => {
            if let ExprKind::Identifier(method_name) = &smc.method.kind {
                if has_possibly_assigned_arg(&smc.args, ctx) {
                    let method = static_target_fqcn(&smc.class, ctx, db, file)
                        .and_then(|fqcn| find_method(db, &fqcn, method_name.as_ref()));
                    if let Some(method) = method {
                        promote_byref_args(&method.params, &smc.args, ctx);
                    }
                }
            }
            for arg in smc.args.iter() {
                if let Some(value) = arg.value() {
                    promote_assignment_effects(value, ctx, db, file);
                }
            }
        }
        ExprKind::New(new) => {
            if has_possibly_assigned_arg(&new.args, ctx) {
                let ctor = static_target_fqcn(&new.class, ctx, db, file)
                    .and_then(|fqcn| find_method(db, &fqcn, "__construct"));
                if let Some(ctor) = ctor {
                    promote_byref_args(&ctor.params, &new.args, ctx);
                }
            }
            for arg in new.args.iter() {
                if let Some(value) = arg.value() {
                    promote_assignment_effects(value, ctx, db, file);
                }
            }
        }
        // For nested &&: LHS is always evaluated; RHS might short-circuit — only recurse LHS.
        ExprKind::Binary(b) if b.op == BinaryOp::BooleanAnd || b.op == BinaryOp::LogicalAnd => {
            promote_assignment_effects(&b.left, ctx, db, file);
        }
        // For nested ||: LHS is always evaluated; RHS might short-circuit — only recurse LHS.
        ExprKind::Binary(b) if b.op == BinaryOp::BooleanOr || b.op == BinaryOp::LogicalOr => {
            promote_assignment_effects(&b.left, ctx, db, file);
        }
        // For all other binary operators (===, !==, instanceof, +, etc.) both sides are evaluated.
        ExprKind::Binary(b) => {
            promote_assignment_effects(&b.left, ctx, db, file);
            promote_assignment_effects(&b.right, ctx, db, file);
        }
        ExprKind::Parenthesized(inner) => {
            promote_assignment_effects(inner, ctx, db, file);
        }
        // The condition always runs; the branches are conditional.
        ExprKind::Ternary(t) => {
            promote_assignment_effects(&t.condition, ctx, db, file);
        }
        ExprKind::Cast(_, inner) => {
            promote_assignment_effects(inner, ctx, db, file);
        }
        // `isset` stops at the first unset operand, so only the first is certain to run.
        ExprKind::Isset(args) => {
            if let Some(first) = args.first() {
                promote_assignment_effects(first, ctx, db, file);
            }
        }
        ExprKind::Array(elements) => {
            for element in elements.iter() {
                if let Some(key) = &element.key {
                    promote_assignment_effects(key, ctx, db, file);
                }
                promote_assignment_effects(element.value(), ctx, db, file);
            }
        }
        // `a ?? b`: only `a` is certain to run — `b` is skipped when `a` is set.
        ExprKind::NullCoalesce(nc) => {
            promote_assignment_effects(&nc.left, ctx, db, file);
        }
        // Array access: both base and index are evaluated; assignments inside either matter.
        ExprKind::ArrayAccess(aa) => {
            promote_assignment_effects(&aa.array, ctx, db, file);
            if let Some(idx) = &aa.index {
                promote_assignment_effects(idx, ctx, db, file);
            }
        }
        ExprKind::PropertyAccess(pa) | ExprKind::NullsafePropertyAccess(pa) => {
            promote_assignment_effects(&pa.object, ctx, db, file);
        }
        _ => {}
    }
}

fn promote_var(var_name: &str, ctx: &mut FlowState) {
    let sym = mir_types::Name::from(var_name);
    if ctx.possibly_assigned_vars.contains(&sym) {
        let ty = ctx.get_var(var_name);
        ctx.narrow_var(var_name, ty);
        std::sync::Arc::make_mut(&mut ctx.possibly_assigned_vars).remove(&sym);
    }
}

/// Cheap pre-check so callee lookup runs only when an argument could be promoted.
fn has_possibly_assigned_arg(args: &[php_ast::owned::Arg], ctx: &FlowState) -> bool {
    args.iter().any(|arg| {
        matches!(arg.value(), Some(v) if matches!(&v.kind, ExprKind::Variable(name)
            if ctx.possibly_assigned_vars.contains(&mir_types::Name::from(name.trim_start_matches('$')))))
    })
}

fn promote_byref_args(
    params: &[mir_codebase::definitions::DeclaredParam],
    args: &[php_ast::owned::Arg],
    ctx: &mut FlowState,
) {
    crate::call::for_each_bound_arg(params, args, |param, arg| {
        if !param.is_byref {
            return;
        }
        if let Some(value) = arg.value() {
            if let ExprKind::Variable(name) = &value.kind {
                promote_var(name.trim_start_matches('$'), ctx);
            }
        }
    });
}

fn find_method(
    db: &dyn MirDatabase,
    fqcn: &str,
    method_name: &str,
) -> Option<std::sync::Arc<mir_codebase::definitions::MethodDef>> {
    crate::db::find_method_respecting_precedence(
        db,
        crate::db::Fqcn::from_str(db, fqcn),
        method_name,
    )
    .map(|(_, method)| method)
}

/// The class named by a static call or `new` target, resolving `self`/`static`/`parent`.
fn static_target_fqcn(
    class: &php_ast::owned::Expr,
    ctx: &FlowState,
    db: &dyn MirDatabase,
    file: &str,
) -> Option<std::sync::Arc<str>> {
    let name = class.kind.resolve_name_ref(db, file)?;
    if name.eq_ignore_ascii_case("self") {
        ctx.self_fqcn.clone()
    } else if name.eq_ignore_ascii_case("static") {
        ctx.static_fqcn.clone().or_else(|| ctx.self_fqcn.clone())
    } else if name.eq_ignore_ascii_case("parent") {
        ctx.parent_fqcn.clone()
    } else {
        Some(std::sync::Arc::from(name.as_str()))
    }
}

/// A `gettype()`/`get_debug_type()` argument, resolved to either a plain
/// variable or a `$obj->prop` property access — lets a single literal-mapping
/// function (`narrow_from_gettype_literal`/`narrow_from_get_debug_type_literal`)
/// dispatch to the right narrowing entry point (`narrow_from_type_fn` vs
/// `narrow_prop_from_type_fn`/`narrow_prop_to_specific_class`) for either
/// receiver shape.
pub(super) enum ScalarArgTarget {
    Var(String),
    Prop(String, String),
}

impl ScalarArgTarget {
    pub(super) fn extract(expr: &php_ast::owned::Expr) -> Option<Self> {
        if let Some(name) = extract_var_name(expr) {
            return Some(ScalarArgTarget::Var(name.to_owned()));
        }
        // `extract_any_prop_access` so a nullsafe receiver (`$x?->prop`) is
        // recognized too — a plain `->` on a null receiver evaluates to null
        // in PHP 8 same as `?->`, so every consumer here already narrows both
        // identically once the target is extracted.
        extract_any_prop_access(expr).map(|(obj, prop)| ScalarArgTarget::Prop(obj, prop))
    }
}

// ---------------------------------------------------------------------------
// Extension methods on Type used only in narrowing
// ---------------------------------------------------------------------------

pub(super) trait UnionNarrowExt {
    fn filter<F: Fn(&Atomic) -> bool>(&self, f: F) -> Type;
}

impl UnionNarrowExt for Type {
    fn filter<F: Fn(&Atomic) -> bool>(&self, f: F) -> Type {
        let mut result = Type::empty();
        result.possibly_undefined = self.possibly_undefined;
        result.from_docblock = self.from_docblock;
        for atomic in &self.types {
            if f(atomic) {
                result.types.push(atomic.clone());
            }
        }
        result
    }
}

pub(crate) fn is_numeric_string(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    // Rust's f64 parser accepts "inf"/"nan"/"infinity" (case-insensitively,
    // optionally signed) as valid floats, but PHP's is_numeric() does not —
    // reject non-finite results so e.g. "NAN" isn't treated as numeric.
    t.parse::<i64>().is_ok() || t.parse::<f64>().is_ok_and(f64::is_finite)
}

/// `count($arr) op N` / `strlen($str) op N` for the equality operators
/// (`===`, `!==`, `==`, `!=`) — the `<`/`<=`/`>`/`>=` forms are normalized
/// and handled inline where those operators are matched; equality is
/// symmetric so, unlike that relational-operator normalization, no operator
/// flip is needed when the call is on the right-hand side.
pub(super) fn narrow_count_or_strlen_equality(
    ctx: &mut FlowState,
    db: &dyn MirDatabase,
    file: &str,
    left: &php_ast::owned::Expr,
    right: &php_ast::owned::Expr,
    op: BinaryOp,
    is_true: bool,
) {
    let count_on_left = extract_count_arg(left).is_some()
        || extract_count_static_prop_arg(left, ctx, db, file).is_some();
    let (count_expr, count_lit) = if count_on_left {
        (left, right)
    } else {
        (right, left)
    };
    if let (Some(target), Some(n)) = (
        extract_count_arg(count_expr),
        extract_int_literal(count_lit),
    ) {
        match target {
            ScalarArgTarget::Var(arr_var) => {
                narrow_array_count_comparison(ctx, &arr_var, op, n, is_true)
            }
            ScalarArgTarget::Prop(obj, prop) => {
                narrow_prop_array_count_comparison(ctx, &obj, &prop, db, file, op, n, is_true)
            }
        }
        return;
    } else if let (Some((fqcn, prop)), Some(n)) = (
        extract_count_static_prop_arg(count_expr, ctx, db, file),
        extract_int_literal(count_lit),
    ) {
        narrow_static_prop_array_count_comparison(ctx, &fqcn, &prop, db, op, n, is_true);
        return;
    }
    let strlen_on_left = extract_strlen_arg(left).is_some()
        || extract_strlen_static_prop_arg(left, ctx, db, file).is_some();
    let (strlen_expr, strlen_lit) = if strlen_on_left {
        (left, right)
    } else {
        (right, left)
    };
    if let (Some(target), Some(n)) = (
        extract_strlen_arg(strlen_expr),
        extract_int_literal(strlen_lit),
    ) {
        match target {
            ScalarArgTarget::Var(str_var) => {
                narrow_string_strlen_comparison(ctx, &str_var, op, n, is_true)
            }
            ScalarArgTarget::Prop(obj, prop) => {
                narrow_prop_string_strlen_comparison(ctx, &obj, &prop, db, file, op, n, is_true)
            }
        }
    } else if let (Some((fqcn, prop)), Some(n)) = (
        extract_strlen_static_prop_arg(strlen_expr, ctx, db, file),
        extract_int_literal(strlen_lit),
    ) {
        narrow_static_prop_string_strlen_comparison(ctx, &fqcn, &prop, db, op, n, is_true);
    }
}

/// Whether `count()`/`strlen() op n` being `is_true` proves the underlying
/// collection/string is non-empty (`Some(true)`) or empty (`Some(false)`);
/// `None` if the comparison proves neither (count/strlen is always >= 0, so
/// e.g. `count($x) < 5` proves nothing about emptiness either way).
pub(super) fn count_or_strlen_emptiness(op: BinaryOp, n: i64, is_true: bool) -> Option<bool> {
    match (op, is_true) {
        (BinaryOp::Greater, true) if n >= 0 => Some(true), // len > 0 (or > n>=0)
        (BinaryOp::GreaterOrEqual, true) if n >= 1 => Some(true), // len >= 1
        (BinaryOp::Less, false) if n >= 1 => Some(true),   // NOT (len < 1)
        (BinaryOp::LessOrEqual, false) if n >= 0 => Some(true), // NOT (len <= 0)
        // len === N / == N, true, for a positive N: an exact positive length is non-empty.
        (BinaryOp::Identical | BinaryOp::Equal, true) if n >= 1 => Some(true),
        // len === 0 / == 0, false: length is proven not zero.
        (BinaryOp::Identical | BinaryOp::Equal, false) if n == 0 => Some(true),
        // len !== 0 / != 0, true: length is proven not zero.
        (BinaryOp::NotIdentical | BinaryOp::NotEqual, true) if n == 0 => Some(true),
        // len !== N / != N, false, for a positive N: length equals that N exactly.
        (BinaryOp::NotIdentical | BinaryOp::NotEqual, false) if n >= 1 => Some(true),
        // Mirror image: len < n / len <= n / NOT(len >= n) / NOT(len > n) with
        // n small enough that, combined with len >= 0, length must be exactly 0.
        (BinaryOp::Less, true) if n <= 1 => Some(false),
        (BinaryOp::LessOrEqual, true) if n <= 0 => Some(false),
        (BinaryOp::GreaterOrEqual, false) if n <= 1 => Some(false),
        (BinaryOp::Greater, false) if n <= 0 => Some(false),
        // len === 0 / == 0, true: length is proven exactly zero.
        (BinaryOp::Identical | BinaryOp::Equal, true) if n == 0 => Some(false),
        // len !== N / != N, false, for N == 0: length equals zero exactly.
        (BinaryOp::NotIdentical | BinaryOp::NotEqual, false) if n == 0 => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::is_numeric_string;

    #[test]
    fn numeric_strings_are_recognized() {
        assert!(is_numeric_string("42"));
        assert!(is_numeric_string("-42"));
        assert!(is_numeric_string("+42"));
        assert!(is_numeric_string("3.14"));
        assert!(is_numeric_string(".5"));
        assert!(is_numeric_string("1e10"));
        assert!(is_numeric_string("  123  "));
    }

    #[test]
    fn non_numeric_strings_are_rejected() {
        assert!(!is_numeric_string(""));
        assert!(!is_numeric_string("   "));
        assert!(!is_numeric_string("hello"));
        assert!(!is_numeric_string("0x1A"));
        assert!(!is_numeric_string("12abc"));
    }

    #[test]
    fn nan_and_infinity_keywords_are_not_numeric() {
        // PHP's is_numeric() rejects these, unlike Rust's f64 parser.
        assert!(!is_numeric_string("NAN"));
        assert!(!is_numeric_string("nan"));
        assert!(!is_numeric_string("INF"));
        assert!(!is_numeric_string("-INF"));
        assert!(!is_numeric_string("Infinity"));
        assert!(!is_numeric_string("-Infinity"));
    }
}
