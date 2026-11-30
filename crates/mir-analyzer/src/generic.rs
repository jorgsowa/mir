/// Generic type inference — infer template bindings from argument types and
/// substitute them into return types.
use rustc_hash::{FxHashMap, FxHashSet};

use mir_codebase::definitions::{DeclaredParam, TemplateParam};
use mir_types::{
    atomic::{ArrayKey, FnParam},
    union::empty_type_params,
    Atomic, Name, Type,
};

use crate::db::MirDatabase;
use crate::subtype::is_subtype;

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// `arg_names[i]` is the name the call used for `arg_types[i]` (`None` for a
/// positional argument), so an argument doesn't have to sit at its declared
/// parameter's index to bind that parameter's template correctly. Pass `&[]`
/// when the call site has no named arguments to track. `self_fqcn` is the class
/// declaring the callee, for `self::CONST` parameter defaults.
pub fn infer_template_bindings(
    db: &dyn MirDatabase,
    template_params: &[TemplateParam],
    params: &[DeclaredParam],
    arg_types: &[Type],
    arg_names: &[Option<String>],
    self_fqcn: Option<&str>,
) -> (FxHashMap<Name, Type>, FxHashSet<Name>) {
    let (mut bindings, unchecked) =
        infer_arg_template_bindings(db, template_params, params, arg_types, arg_names);

    // An omitted `@param T $x = null` binds T to its default's type.
    let passed = bind_args_to_params(params, arg_types, arg_names);
    for param in params {
        if param.is_variadic || passed.iter().any(|(p, _)| std::ptr::eq(*p, param)) {
            continue;
        }
        // A `= null` default makes the declared type `T|null`.
        let Some(atoms) = param.ty.as_deref().map(|t| &t.types) else {
            continue;
        };
        let mut templates = atoms.iter().filter(|a| !matches!(a, Atomic::TNull));
        let (Some(Atomic::TTemplateParam { name, .. }), None) =
            (templates.next(), templates.next())
        else {
            continue;
        };
        let Some(tp) = template_params
            .iter()
            .find(|tp| tp.name.as_ref() == name.as_ref())
        else {
            continue;
        };
        if let Some(default) = crate::call::literal_default_type(db, param, self_fqcn) {
            if tp
                .bound
                .as_deref()
                .is_none_or(|b| is_subtype(db, &default, b))
            {
                bindings.entry(*name).or_insert(default);
            }
        }
    }

    // For any template not bound through arguments, fall back to its declared
    // default (`@template T = Default`), then its bound, then mixed.
    for tp in template_params {
        bindings
            .entry(Name::from(tp.name.as_ref()))
            .or_insert_with(|| {
                tp.default
                    .as_deref()
                    .or(tp.bound.as_deref())
                    .cloned()
                    .unwrap_or_else(Type::mixed)
            });
    }

    // A default/bound can itself reference another template (`@template
    // TReturn = T`, `@template U of T`) — resolve those chains against the
    // bindings just computed above (arg-bound templates and sibling
    // fallbacks alike), or the raw unresolved template atom leaks through
    // (e.g. into a return type, turning a concrete arg's type into `mixed`
    // downstream). Substituting an already-concrete binding is a no-op, so
    // this only affects entries that still carry a raw template atom.
    // Iterate to a fixed point since chains can nest (`U = T`, `V = U`);
    // `template_params.len()` iterations is always enough to resolve any
    // acyclic chain of that length.
    for _ in 0..template_params.len() {
        let mut changed = false;
        for tp in template_params {
            let name = Name::from(tp.name.as_ref());
            if let Some(current) = bindings.get(&name) {
                let substituted = current.substitute_templates(&bindings);
                if substituted != *current {
                    bindings.insert(name, substituted);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    (bindings, unchecked)
}

/// Same named-argument handling as [`infer_template_bindings`], but skips its
/// bound/mixed fallback for templates no argument bound.
pub fn infer_arg_template_bindings(
    db: &dyn MirDatabase,
    template_params: &[TemplateParam],
    params: &[DeclaredParam],
    arg_types: &[Type],
    arg_names: &[Option<String>],
) -> (FxHashMap<Name, Type>, FxHashSet<Name>) {
    let mut bindings: FxHashMap<Name, Type> = FxHashMap::default();
    // Contributions from a `TemplateResidual::FullyExplainedByAlternative`
    // match (e.g. the `null` in `T|null` matched against a bare `null` arg)
    // land here instead of directly in `bindings` — such a contribution
    // proves nothing about what the template actually is, so it must never
    // be allowed to merge into (and contaminate) a DIFFERENT parameter's
    // real binding for the same template name. Used only as a last-resort
    // fallback once every parameter has been processed, below.
    let mut risky_fallback: FxHashMap<Name, Type> = FxHashMap::default();
    let template_names: FxHashSet<Name> = template_params
        .iter()
        .map(|tp| Name::from(tp.name.as_ref()))
        .collect();

    let mut bound_pairs = bind_args_to_params(params, arg_types, arg_names);
    // Callable params only fill templates no other argument bound.
    bound_pairs.sort_by_key(|(param, _)| param.ty.as_deref().is_some_and(has_callable_atomic));
    for (param, arg_ty) in bound_pairs {
        if let Some(param_ty) = &param.ty {
            if param.is_variadic {
                // Variadic docblock types are written aggregate-style
                // (`@param array<X> $args`); each individual argument is an
                // `X`, so unwrap one array layer before matching.
                let elem = variadic_element_type(param_ty);
                infer_from_pair(
                    db,
                    elem,
                    arg_ty,
                    &template_names,
                    &mut bindings,
                    &mut risky_fallback,
                );
            } else {
                infer_from_pair(
                    db,
                    param_ty,
                    arg_ty,
                    &template_names,
                    &mut bindings,
                    &mut risky_fallback,
                );
            }
        }
    }

    // `@template Q of Query<R>`: once Q is bound, match its bound against that
    // binding to learn templates (R) no argument mentioned directly.
    for tp in template_params {
        let Some(bound) = tp.bound.as_deref() else {
            continue;
        };
        let Some(bound_arg) = bindings.get(&Name::from(tp.name.as_ref())).cloned() else {
            continue;
        };
        let mut derived = FxHashMap::default();
        infer_from_pair(
            db,
            bound,
            &bound_arg,
            &template_names,
            &mut derived,
            &mut FxHashMap::default(),
        );
        for (name, val) in derived {
            bindings.entry(name).or_insert(val);
        }
    }

    // Use a risky contribution only where NO real parameter ever bound this
    // template name for real — `unchecked` is computed from exactly those
    // fallback uses, so a name a different parameter legitimately bound
    // stays fully checked. Merging a risky contribution straight into
    // `bindings` would mark the name unchecked whatever else bound it.
    let mut unchecked: FxHashSet<Name> = FxHashSet::default();
    for (name, val) in risky_fallback {
        if let std::collections::hash_map::Entry::Vacant(e) = bindings.entry(name) {
            e.insert(val);
            unchecked.insert(name);
        }
    }

    (bindings, unchecked)
}

/// Pair each argument with the parameter it actually binds to, honoring
/// named-argument reordering the same way `call::args::counts::check_counts`
/// does (a diagnostics-emitting superset of this same resolution) — a named
/// argument can appear at any textual position, so template inference can't
/// assume `arg_types[i]` feeds `params[i]`. `arg_names` shorter than
/// `arg_types` (or empty) is treated as if every remaining argument were
/// positional, so callers that never track argument names can pass `&[]`.
fn bind_args_to_params<'p, 'a>(
    params: &'p [DeclaredParam],
    arg_types: &'a [Type],
    arg_names: &[Option<String>],
) -> Vec<(&'p DeclaredParam, &'a Type)> {
    let variadic_index = params.iter().position(|p| p.is_variadic);
    let max_positional = variadic_index.unwrap_or(params.len());
    let mut used = vec![false; params.len()];
    let mut out = Vec::with_capacity(arg_types.len());
    let mut positional = 0usize;

    for (i, arg_ty) in arg_types.iter().enumerate() {
        if let Some(Some(name)) = arg_names.get(i) {
            if let Some(pi) = params.iter().position(|p| p.name.as_ref() == name.as_str()) {
                if !used[pi] {
                    used[pi] = true;
                    out.push((&params[pi], arg_ty));
                }
            } else if let Some(vi) = variadic_index {
                out.push((&params[vi], arg_ty));
            }
            continue;
        }

        while positional < max_positional && used[positional] {
            positional += 1;
        }
        let pi = if positional < max_positional {
            Some(positional)
        } else {
            variadic_index
        };
        if let Some(pi) = pi {
            if pi < max_positional {
                used[pi] = true;
                positional += 1;
            }
            out.push((&params[pi], arg_ty));
        }
    }

    out
}

/// For a variadic parameter declared aggregate-style (`@param array<X> $args`
/// or `list<X>`), return the element type `X` that each individual argument
/// must match. Types that aren't a single array/list atomic are returned
/// unchanged (e.g. `@param string ...$args` stores the bare element type).
pub(crate) fn variadic_element_type(ty: &Type) -> &Type {
    if ty.types.len() == 1 {
        match &ty.types[0] {
            Atomic::TArray { key, value } | Atomic::TNonEmptyArray { key, value }
                if key_admits_int_variadic_index(key) =>
            {
                value
            }
            Atomic::TList { value } | Atomic::TNonEmptyList { value } => value,
            _ => ty,
        }
    } else {
        ty
    }
}

/// Whether `key` is compatible with the implicit int-indexed variadic
/// convention (`@param array<int, V> ...$args` means "each arg is V") — a
/// key type that's definitely string-only (`@param array<string, int>
/// ...$maps`) means each argument literally IS a string-keyed array, not a
/// bare `V`, so it must NOT be unwrapped.
pub(crate) fn key_admits_int_variadic_index(key: &Type) -> bool {
    key.is_empty() || key.types.iter().any(|a| a.is_int())
}

/// Check that each binding satisfies the template's declared bound, using
/// the codebase to resolve class inheritance chains. This is inheritance-aware
/// and will accept subclasses that satisfy their parent's bound.
/// Returns a list of `(template_name, inferred_type, resolved_bound)` for
/// violations. `resolved_bound` has any other already-bound template params
/// (e.g. `@template U of T`) substituted in, so it names the concrete type
/// the violation was actually checked against rather than the bound's raw,
/// possibly-still-templated docblock spelling.
///
/// `receiver_fqcn` is the call site's late-static-bound class (the actual
/// receiver for an instance/static method call; `None` when there is no
/// receiver, e.g. a free function call or a class-declaration-time check
/// like `@implements`'s own type-arg bound check). A `@template T of static`
/// bound was collected once, at the class's own declaration site, as
/// `static(DeclaringClass)` — the only class known then — so without this it
/// always checks against the declaring class instead of the real receiver,
/// missing violations where a call through a subclass narrows what `static`
/// must mean. `@template T of self` is intentionally left untouched: unlike
/// `static`, `self` always means the exact declaring class regardless of
/// the receiver.
pub fn check_template_bounds_with_inheritance<'a>(
    db: &dyn MirDatabase,
    bindings: &'a FxHashMap<Name, Type>,
    template_params: &'a [TemplateParam],
    unchecked: &FxHashSet<Name>,
    receiver_fqcn: Option<&str>,
) -> Vec<(&'a Name, &'a Type, Type)> {
    // An inferred type that still contains unresolved template placeholders or
    // self/static cannot be meaningfully checked against the bound here — it
    // resolves only at a concrete call site (e.g. Eloquent's TRelatedModel
    // bound by `self`/`static` inside the defining class). An intersection
    // (e.g. `TChild&Countable`) is unresolved as a whole if any part is, since
    // `is_subtype` would otherwise compare the still-templated part literally.
    fn is_unresolved(ty: &Type, template_params: &[TemplateParam]) -> bool {
        ty.types.iter().any(|a| match a {
            Atomic::TTemplateParam { .. }
            | Atomic::TKeyOf { .. }
            | Atomic::TValueOf { .. }
            | Atomic::TSelf { .. }
            | Atomic::TStaticObject { .. }
            | Atomic::TParent { .. } => true,
            Atomic::TNamedObject { fqcn, type_params } => {
                (type_params.is_empty() && !fqcn.contains('\\') && {
                    let name = fqcn.as_str();
                    name.eq_ignore_ascii_case("self")
                        || name.eq_ignore_ascii_case("static")
                        || name.eq_ignore_ascii_case("parent")
                        || template_params.iter().any(|tp| tp.name.as_ref() == name)
                }) || type_params
                    .iter()
                    .any(|t| is_unresolved_shallow(t, template_params))
            }
            Atomic::TIntersection { parts } => {
                parts.iter().any(|p| is_unresolved(p, template_params))
            }
            _ => false,
        })
    }

    let mut violations = Vec::new();
    // A template name declared twice (e.g. a bare `@template T` alongside a
    // bounded `@template T of X`, or two conflicting bounds) collapses to one
    // binding in `bindings` — checking that single binding against EVERY
    // duplicate's own bound treats each extra declaration as an unrelated,
    // additional constraint the caller never actually agreed to satisfy. Only
    // check the first declaration for a given name, matching the "first
    // wins" convention `infer_template_bindings`'s unbound-fallback already
    // uses for the same malformed-docblock case.
    let mut seen_names: FxHashSet<&Name> = FxHashSet::default();
    for tp in template_params {
        if !seen_names.insert(&tp.name) {
            continue;
        }
        if unchecked.contains(&tp.name) {
            continue;
        }
        if let Some(bound) = &tp.bound {
            if let Some(inferred) = bindings.get(&tp.name) {
                // Substitute already-bound template params into the bound before
                // comparing — handles `@template B of A` where A itself is a
                // template that was just bound from another argument.
                let resolved_bound =
                    resolve_static_in_bound(bound.substitute_templates(bindings), receiver_fqcn);
                // A bound naming a template left unbound here (a class template in a static
                // call) is checked against that template's own bound.
                let resolved_bound = if resolved_bound
                    .types
                    .iter()
                    .any(|a| matches!(a, Atomic::TTemplateParam { .. }))
                {
                    let mut widened = Type::empty();
                    for a in &resolved_bound.types {
                        match a {
                            Atomic::TTemplateParam { as_type, .. } => widened.merge_with(as_type),
                            other => widened.add_type(other.clone()),
                        }
                    }
                    widened
                } else {
                    resolved_bound
                };
                if !resolved_bound.is_mixed()
                    && !inferred.is_mixed()
                    && !is_unresolved(inferred, template_params)
                    && !is_subtype(db, inferred, &resolved_bound)
                    && !is_wider_than_literal_bound(db, inferred, &resolved_bound)
                {
                    violations.push((&tp.name, inferred, resolved_bound));
                }
            }
        }
    }
    violations
}

/// A bound violation on a parameter typed as the template itself is reported under the argument kinds.
pub(crate) fn template_bound_issue(
    db: &dyn MirDatabase,
    fn_name: &str,
    params: &[DeclaredParam],
    name: &Name,
    inferred: &Type,
    bound: &Type,
    strict_types: bool,
) -> (mir_issues::IssueKind, mir_issues::Severity) {
    use mir_issues::{IssueKind, Severity};
    let is_template = |a: &Atomic| match a {
        Atomic::TTemplateParam { name: n, .. } => n == name,
        Atomic::TNamedObject { fqcn, type_params } => fqcn == name && type_params.is_empty(),
        _ => false,
    };
    let expected = format!("{bound}");
    let actual = format!("{inferred}");
    let Some(param) = params
        .iter()
        .find(|p| p.ty.as_ref().is_some_and(|t| t.contains(is_template)))
    else {
        let kind = IssueKind::InvalidTemplateParam {
            name: name.to_string(),
            expected_bound: expected,
            actual,
        };
        return (kind, Severity::Error);
    };
    let param = param.name.to_string();
    let fn_name = fn_name.to_string();
    // A value wider than the bound may still hold an allowed one; a float never holds an int.
    let narrows_to_bound = inferred.types.iter().all(|a| {
        let single = Type::single(a.clone());
        is_subtype(db, &single, bound)
            || crate::call::scalar_refinement_coercion(&single, bound)
            || bound.types.iter().any(|b| {
                !(b.is_int() && matches!(a, Atomic::TFloat | Atomic::TLiteralFloat(..)))
                    && is_subtype(db, &Type::single(b.clone()), &single)
            })
    });
    if narrows_to_bound {
        let kind = IssueKind::ArgumentTypeCoercion {
            param,
            fn_name,
            expected,
            actual,
        };
        (kind, Severity::Info)
    } else if !strict_types
        // A string juggled to a number, as for a plain `int|float` parameter.
        && inferred.types.iter().all(Atomic::is_string)
        && crate::call::only_scalars(inferred)
        && crate::call::converts_to(inferred, bound)
    {
        let kind = IssueKind::InvalidScalarArgument {
            param,
            fn_name,
            expected,
            actual,
        };
        (kind, Severity::Warning)
    } else {
        let kind = IssueKind::InvalidArgument {
            param,
            fn_name,
            expected,
            actual,
        };
        (kind, Severity::Error)
    }
}

/// `int` against a `1|2` bound may hold an allowed value: a coercion, not a violation.
fn is_wider_than_literal_bound(db: &dyn MirDatabase, inferred: &Type, bound: &Type) -> bool {
    bound
        .types
        .iter()
        .all(|a| matches!(a, Atomic::TLiteralInt(_) | Atomic::TLiteralString(_)))
        && is_subtype(db, bound, inferred)
}

/// Replace a `static` atom in a (already template-substituted) bound with
/// the call site's actual receiver class, when known. `static` was filled in
/// at collection time with the class that DECLARES the template — the only
/// class known at that point — so without this, `@template T of static` can
/// only ever be checked against the declaring class, missing violations
/// where a call through a subclass narrows what `static` actually means at
/// this call site (`self` is left alone; it never late-binds).
fn resolve_static_in_bound(bound: Type, receiver_fqcn: Option<&str>) -> Type {
    let Some(fqcn) = receiver_fqcn else {
        return bound;
    };
    let from_docblock = bound.from_docblock;
    let possibly_undefined = bound.possibly_undefined;
    let types: Vec<Atomic> = bound
        .types
        .into_iter()
        .map(|a| resolve_static_in_bound_atomic(a, fqcn))
        .collect();
    let mut result = Type::from_vec(types);
    result.from_docblock = from_docblock;
    result.possibly_undefined = possibly_undefined;
    result
}

/// Recurse into a container atomic's own type args when replacing `static` —
/// a bound like `@template U of Collection<static>` carries the placeholder
/// one level down inside `Collection`'s type_params, not at the top level,
/// so a shallow top-level-only replacement never reaches it.
fn resolve_static_in_bound_atomic(a: Atomic, fqcn: &str) -> Atomic {
    match a {
        Atomic::TStaticObject { .. } => Atomic::TNamedObject {
            fqcn: Name::from(fqcn),
            type_params: empty_type_params(),
        },
        Atomic::TNamedObject {
            fqcn: obj_fqcn,
            type_params,
        } => Atomic::TNamedObject {
            fqcn: obj_fqcn,
            type_params: type_params
                .iter()
                .cloned()
                .map(|t| resolve_static_in_bound(t, Some(fqcn)))
                .collect::<Vec<_>>()
                .into(),
        },
        Atomic::TIntersection { parts } => Atomic::TIntersection {
            parts: parts
                .iter()
                .cloned()
                .map(|t| resolve_static_in_bound(t, Some(fqcn)))
                .collect::<Vec<_>>()
                .into(),
        },
        other => other,
    }
}

/// Shallow variant of the unresolved-placeholder check for nested type params
/// (one level is enough: `Collection<TKey, ...>` with a bare `TKey` inside).
/// Must check the name against the actual declared `template_params` — an
/// ordinary concrete class name is also a bare, namespace-less `TNamedObject`
/// and must not be mistaken for an unbound placeholder.
fn is_unresolved_shallow(ty: &Type, template_params: &[TemplateParam]) -> bool {
    ty.types.iter().any(|a| match a {
        Atomic::TTemplateParam { .. }
        | Atomic::TSelf { .. }
        | Atomic::TStaticObject { .. }
        | Atomic::TParent { .. } => true,
        Atomic::TNamedObject { fqcn, type_params } => {
            type_params.is_empty() && !fqcn.contains('\\') && {
                let name = fqcn.as_str();
                name.eq_ignore_ascii_case("self")
                    || name.eq_ignore_ascii_case("static")
                    || name.eq_ignore_ascii_case("parent")
                    || template_params.iter().any(|tp| tp.name.as_ref() == name)
            }
        }
        _ => false,
    })
}

/// `class-string<T>`/`interface-string<T>` naming a class template a bare receiver left unbound
/// widens to its bound's class-string; left raw, `T` reads as a class name. Templates in the
/// caller's own scope stay raw.
pub(crate) fn bound_unbound_class_string_templates(
    ty: Type,
    class_template_params: impl FnOnce() -> Option<std::sync::Arc<[TemplateParam]>>,
    in_scope: &FxHashSet<Name>,
) -> Type {
    // A namespaced name is a class, never a template.
    let may_name_template = |a: &Atomic| {
        matches!(a, Atomic::TClassString(Some(n)) | Atomic::TInterfaceString(Some(n))
            if !n.as_ref().contains('\\') && !in_scope.contains(n))
    };
    if !ty.types.iter().any(may_name_template) {
        return ty;
    }
    let Some(class_template_params) = class_template_params() else {
        return ty;
    };
    let unbound_template = |name: &Name| {
        (!in_scope.contains(name))
            .then(|| class_template_params.iter().find(|tp| tp.name == *name))
            .flatten()
    };
    let needs_rewrite = ty.types.iter().any(|a| {
        matches!(a, Atomic::TClassString(Some(n)) | Atomic::TInterfaceString(Some(n)) if unbound_template(n).is_some())
    });
    if !needs_rewrite {
        return ty;
    }
    let bound_class = |tp: &TemplateParam| match tp.bound.as_deref().map(|b| b.types.as_slice()) {
        Some([Atomic::TNamedObject { fqcn, .. }]) => Some(*fqcn),
        _ => None,
    };
    let mut out = Type::empty();
    out.possibly_undefined = ty.possibly_undefined;
    out.from_docblock = ty.from_docblock;
    for atomic in &ty.types {
        let rewritten = match atomic {
            Atomic::TClassString(Some(n)) => {
                unbound_template(n).map(|tp| Atomic::TClassString(bound_class(tp)))
            }
            Atomic::TInterfaceString(Some(n)) => {
                unbound_template(n).map(|tp| Atomic::TInterfaceString(bound_class(tp)))
            }
            _ => None,
        };
        out.add_type(rewritten.unwrap_or_else(|| atomic.clone()));
    }
    out
}

/// What reading through template `tp` yields for the type argument `ty`: a call-site
/// `contravariant X` or `*` says nothing above the template's own bound.
fn read_type_of_arg(tp: &TemplateParam, ty: &Type) -> Type {
    match crate::subtype::call_site_variance(ty) {
        Some((variance, bound))
            if variance == mir_types::Variance::Contravariant || bound.is_mixed() =>
        {
            tp.bound.as_deref().cloned().unwrap_or_else(Type::mixed)
        }
        _ => ty.clone(),
    }
}

/// Build template bindings from a receiver's concrete type params.
///
/// Zips `class_template_params` (e.g. `[T]` declared on the class) with
/// `receiver_type_params` (e.g. `[User]` from `Collection<User>`) to produce
/// `{ T → User }`. If the receiver supplies fewer type params than the class
/// declares, the trailing template params are left unbound. If the receiver
/// supplies more, the extras are ignored.
pub fn build_class_bindings(
    class_template_params: &[TemplateParam],
    receiver_type_params: &[Type],
) -> FxHashMap<Name, Type> {
    let mut bindings: FxHashMap<Name, Type> = class_template_params
        .iter()
        .zip(receiver_type_params.iter())
        .map(|(tp, ty)| (Name::from(tp.name.as_ref()), read_type_of_arg(tp, ty)))
        .collect();

    // A bare class ref supplies fewer type args than the class declares (most
    // commonly zero, e.g. `new TypedList()` for `class TypedList<T = int>`) —
    // fall back to each unbound template's declared default, when it has
    // one. Left unbound, every downstream consumer would treat a bare ref
    // as an unconstrained wildcard despite a concrete `@template T = Default`.
    //
    // Deliberately only handles a template that HAS a declared default —
    // does NOT insert any entry (let alone fall back to `tp.bound` or
    // `mixed`) for a template with neither, matching the pre-existing,
    // deliberate behavior of leaving such a template's atom raw/unsubstituted
    // (several fixtures, e.g. `bounded_unbound_template_no_false_positive`
    // and `bare_subclass_extends_fixed_property_type_resolves`'s
    // `noFixedTemplateStaysRaw` case, depend on this permissiveness).
    for tp in class_template_params {
        // A `null` default marks a slot a fresh instance leaves unset; a bare ref may hold a filled one.
        if let Some(default) = tp
            .default
            .as_deref()
            .filter(|d| !d.is_single() || !d.is_nullable())
        {
            bindings
                .entry(Name::from(tp.name.as_ref()))
                .or_insert_with(|| default.clone());
        }
    }

    bindings
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

/// Outcome of matching a param union's template/concrete alternatives against
/// an arg for a single call site.
enum TemplateResidual {
    /// No filtering applies (no concrete alternatives in the union, or none of
    /// them matched anything in the arg): bind the template directly to the
    /// full `arg_ty`.
    UseArg,
    /// A concrete alternative absorbed part of the arg; bind the template to
    /// what's left after subtracting it.
    Filtered(Type),
    /// Every arg atomic was already explained by a concrete alternative in the
    /// union (e.g. the `null` in `T|null` matching a bare `null` argument).
    /// `T` itself was never actually exercised by this call — the wrapped
    /// value is still `arg_ty`, so a caller that substitutes the binding into
    /// a return type keeps propagating it (e.g. `T|null` called with `null`
    /// still returns `null`, not `mixed|null`) — but the binding must be
    /// excluded from bound-checking: it proves nothing about what `T` is.
    FullyExplainedByAlternative(Type),
}

impl TemplateResidual {
    fn bind_value<'a>(&'a self, arg_ty: &'a Type) -> &'a Type {
        match self {
            TemplateResidual::UseArg => arg_ty,
            TemplateResidual::Filtered(t) | TemplateResidual::FullyExplainedByAlternative(t) => t,
        }
    }

    fn is_risky(&self) -> bool {
        matches!(self, TemplateResidual::FullyExplainedByAlternative(_))
    }
}

/// If `param_ty` is a union mixing template placeholders with concrete atomics,
/// compute what the template should actually bind to after subtracting the
/// concrete atomics matched in `arg_ty` — see [`TemplateResidual`].
fn compute_template_residual(
    param_ty: &Type,
    arg_ty: &Type,
    template_names: &FxHashSet<Name>,
) -> TemplateResidual {
    let mut has_template = false;
    let mut has_template_class_string = false;
    let mut concrete: Vec<&Atomic> = Vec::new();
    for a in &param_ty.types {
        if is_template_atomic(a, template_names) {
            has_template = true;
        } else if matches!(a, Atomic::TClassString(Some(n)) | Atomic::TInterfaceString(Some(n)) if template_names.contains(n))
        {
            // `class-string<T>`/`interface-string<T>` alongside a bare `T`
            // (Mockery's `class-string<TMock>|TMock` pattern): the
            // class-string/interface-string alternative binds those args
            // itself, so the bare template must not also absorb them.
            has_template_class_string = true;
        } else {
            concrete.push(a);
        }
    }
    if !has_template || (concrete.is_empty() && !has_template_class_string) {
        return TemplateResidual::UseArg;
    }
    let mut residual = Type::empty();
    residual.from_docblock = arg_ty.from_docblock;
    residual.possibly_undefined = arg_ty.possibly_undefined;
    let mut class_string_consumed = false;
    let mut container_consumed = false;
    for a in &arg_ty.types {
        // A plain `string` may name a class, so it fills the class-string alternative, not `T`.
        let consumed_by_class_string = has_template_class_string
            && matches!(
                a,
                Atomic::TClassString(_)
                    | Atomic::TInterfaceString(_)
                    | Atomic::TString
                    | Atomic::TNonEmptyString
                    | Atomic::TNonFalsyString
                    | Atomic::TRefinedString { .. }
            )
            || matches!(a, Atomic::TLiteralString(s) if has_template_class_string && literal_is_class_like(s));
        if consumed_by_class_string {
            class_string_consumed = true;
            continue;
        }
        if let Some(c) = concrete.iter().find(|c| atomics_match_for_filter(c, a)) {
            // `T|array<T>` matched against `array<X>`: the blanket
            // "any array matches any array" rule in `atomics_match_for_filter`
            // consumes this arg atomic here, but `array<T>` itself carries the
            // template — its element is bound properly by the dedicated
            // `TArray`/`TList`/`TClosure` arm in `infer_from_pair`. Don't also
            // let the bare `T` slot absorb the whole wrapper (that would bind
            // `T` to e.g. `array<X>` instead of `X`, and any bound check on it
            // would then always fail regardless of `X`).
            if atomic_carries_template(c, template_names) {
                container_consumed = true;
            }
            continue;
        }
        residual.add_type(a.clone());
    }
    if residual.types.is_empty() {
        // An EMPTY residual is meaningful when a `class-string<T>` alternative
        // or a template-carrying container alternative (`array<T>`,
        // `Closure(): T`, ...) consumed the args: the bare template binds
        // nothing at all here, since the real binding comes from elsewhere.
        if class_string_consumed || container_consumed {
            return TemplateResidual::Filtered(residual);
        }
        // Otherwise every arg atomic matched a plain concrete alternative
        // (e.g. `null` against `T|null`) — bind the raw arg for substitution
        // purposes, but flag it as unfit for bound-checking.
        return TemplateResidual::FullyExplainedByAlternative(arg_ty.clone());
    }
    if residual.types.len() == arg_ty.types.len() && !class_string_consumed {
        return TemplateResidual::UseArg;
    }
    TemplateResidual::Filtered(residual)
}

/// Whether a string literal is shaped like a class reference: backslash-
/// separated identifier segments, with at least one backslash or an
/// uppercase letter (`stdClass`). Filters out Mockery's `'alias:Foo'` /
/// `'overload:Foo'` prefixes and plain lowercase words.
fn literal_is_class_like(s: &str) -> bool {
    let t = s.trim_start_matches('\\');
    if t.is_empty() {
        return false;
    }
    let shape_ok = t.split('\\').all(|seg| {
        !seg.is_empty()
            && seg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || !c.is_ascii())
            && !seg.chars().next().is_some_and(|c| c.is_ascii_digit())
    });
    shape_ok && (s.contains('\\') || t.chars().any(|c| c.is_ascii_uppercase()))
}

fn is_template_atomic(a: &Atomic, template_names: &FxHashSet<Name>) -> bool {
    match a {
        Atomic::TTemplateParam { .. } => true,
        Atomic::TNamedObject { fqcn, type_params } => {
            type_params.is_empty() && !fqcn.contains('\\') && template_names.contains(fqcn)
        }
        // `(T&Countable)|null`: the intersection carries the template, so it must
        // be classified the same as a bare `T` alternative — otherwise it's
        // mistaken for a *concrete* alternative and the union's real template
        // never registers, so `null` (matched by the sibling `|null` alternative)
        // gets bound to `T` directly instead of being recognized as fully
        // explained by that alternative.
        Atomic::TIntersection { parts } => parts.iter().any(|p| {
            p.types
                .iter()
                .any(|pa| is_template_atomic(pa, template_names))
        }),
        _ => false,
    }
}

/// Whether a *concrete-shaped* atomic (one `is_template_atomic` already ruled
/// out of the bare-template bucket) still carries the template somewhere
/// inside — e.g. `array<T>`, `list<T>`, `Closure(T): R`. Those container
/// kinds have their own dedicated structural arm in `infer_from_pair`, which
/// binds the template from the container's element/param/return type
/// directly; used only to keep `compute_template_residual` from *also*
/// letting the bare template absorb the whole container when one of these
/// matches an arg atomic (see its `container_consumed` handling).
fn atomic_carries_template(a: &Atomic, template_names: &FxHashSet<Name>) -> bool {
    match a {
        Atomic::TArray { key, value } | Atomic::TNonEmptyArray { key, value } => {
            key.types
                .iter()
                .any(|t| is_template_atomic(t, template_names))
                || value
                    .types
                    .iter()
                    .any(|t| is_template_atomic(t, template_names))
        }
        Atomic::TList { value } | Atomic::TNonEmptyList { value } => value
            .types
            .iter()
            .any(|t| is_template_atomic(t, template_names)),
        Atomic::TClosure { data } => {
            data.params.iter().any(|p| {
                p.ty.as_ref().is_some_and(|t| {
                    t.to_union()
                        .types
                        .iter()
                        .any(|a| is_template_atomic(a, template_names))
                })
            }) || data
                .return_type
                .types
                .iter()
                .any(|t| is_template_atomic(t, template_names))
        }
        Atomic::TCallable {
            params,
            return_type,
            ..
        } => {
            params.iter().flat_map(|ps| ps.iter()).any(|p| {
                p.ty.as_ref().is_some_and(|t| {
                    t.to_union()
                        .types
                        .iter()
                        .any(|a| is_template_atomic(a, template_names))
                })
            }) || return_type.as_ref().is_some_and(|r| {
                r.types
                    .iter()
                    .any(|t| is_template_atomic(t, template_names))
            })
        }
        _ => false,
    }
}

/// Conservative atomic-kind match for filtering arg atomics out of a residual.
/// Returns true when an arg atomic is "covered" by a concrete param atomic so
/// the template need not absorb it. Beyond the scalar kinds, also covers
/// array-shaped, same-class named-object, and closure alternatives — e.g.
/// `T|array` matched against an `array<string, int>` arg, or `T|Foo` matched
/// against a `Foo` arg. A named-object match requires the exact same class:
/// a subtype arg (e.g. `Bar extends Foo` against a `T|Foo` param) must still
/// bind the template, since dropping it there would silently discard the
/// subtype's extra specificity.
fn atomics_match_for_filter(concrete: &Atomic, arg: &Atomic) -> bool {
    matches!(
        (concrete, arg),
        (Atomic::TNull, Atomic::TNull)
            | (Atomic::TBool, Atomic::TBool)
            | (Atomic::TBool, Atomic::TTrue)
            | (Atomic::TBool, Atomic::TFalse)
            | (Atomic::TTrue, Atomic::TTrue)
            | (Atomic::TFalse, Atomic::TFalse)
            | (Atomic::TInt, Atomic::TInt)
            | (Atomic::TFloat, Atomic::TFloat)
            | (Atomic::TIntegralFloat, Atomic::TIntegralFloat)
            | (Atomic::TFloat, Atomic::TIntegralFloat)
            | (Atomic::TIntegralFloat, Atomic::TFloat)
            | (Atomic::TString, Atomic::TString)
            | (Atomic::TClosure { .. }, Atomic::TClosure { .. })
            | (Atomic::TCallable { .. }, Atomic::TCallable { .. })
            | (Atomic::TCallable { .. }, Atomic::TClosure { .. })
    ) || (concrete.is_array() && arg.is_array())
        || matches!(
            (concrete, arg),
            (Atomic::TNamedObject { fqcn: cf, .. }, Atomic::TNamedObject { fqcn: af, .. })
                if cf == af
        )
        // A plain `Closure` argument fills a `Closure(...)`/`callable` alternative.
        || matches!(
            (concrete, arg),
            (Atomic::TClosure { .. } | Atomic::TCallable { .. }, Atomic::TNamedObject { fqcn, .. })
                if fqcn.eq_ignore_ascii_case("Closure")
        )
}

fn has_callable_atomic(ty: &Type) -> bool {
    ty.types
        .iter()
        .any(|a| matches!(a, Atomic::TClosure { .. } | Atomic::TCallable { .. }))
}

/// A callable's parameter types are contravariant evidence: they bind a
/// template only when nothing bound it before, never widen an existing binding.
fn infer_from_callable_params(
    db: &dyn MirDatabase,
    p_params: &[FnParam],
    a_params: &[FnParam],
    template_names: &FxHashSet<Name>,
    bindings: &mut FxHashMap<Name, Type>,
    risky_fallback: &mut FxHashMap<Name, Type>,
) {
    let already_bound: FxHashSet<Name> = bindings.keys().copied().collect();
    let mut from_params: FxHashMap<Name, Type> = FxHashMap::default();
    for (pp, ap) in p_params.iter().zip(a_params.iter()) {
        if let (Some(pt), Some(at)) = (pp.ty.as_ref(), ap.ty.as_ref()) {
            infer_from_pair(
                db,
                &pt.to_union(),
                &at.to_union(),
                template_names,
                &mut from_params,
                risky_fallback,
            );
        }
    }
    for (name, ty) in from_params {
        if !already_bound.contains(&name) {
            bindings
                .entry(name)
                .or_insert_with(Type::empty)
                .merge_with(&ty);
        }
    }
}

/// For a param union of several bare templates (`T|U`), the arg atoms `name` binds:
/// those its bound accepts, else those no sibling bound accepts and its bound is
/// unresolved (`U of value-of<T>`). `None` when `name` is the union's only template.
fn template_share(
    db: &dyn MirDatabase,
    bind: &Type,
    name: Name,
    param_ty: &Type,
    template_names: &FxHashSet<Name>,
) -> Option<Type> {
    let siblings: Vec<(Name, &Type)> = param_ty
        .types
        .iter()
        .filter_map(|a| match a {
            Atomic::TTemplateParam { name, as_type, .. } if template_names.contains(name) => {
                Some((*name, &**as_type))
            }
            _ => None,
        })
        .collect();
    if siblings.len() < 2 {
        return None;
    }
    let unresolved = |b: &Type| {
        b.types.iter().any(|a| {
            matches!(
                a,
                Atomic::TTemplateParam { .. } | Atomic::TValueOf { .. } | Atomic::TKeyOf { .. }
            )
        })
    };
    let mut share = Type::empty();
    for atom in &bind.types {
        let atom_ty = Type::single(atom.clone());
        let accepting: Vec<Name> = siblings
            .iter()
            .filter(|(_, b)| crate::subtype::is_subtype(db, &atom_ty, b))
            .map(|(n, _)| *n)
            .collect();
        let candidates = if accepting.is_empty() {
            siblings
                .iter()
                .filter(|(_, b)| unresolved(b))
                .map(|(n, _)| *n)
                .collect()
        } else {
            accepting
        };
        if candidates.is_empty() || candidates.contains(&name) {
            share.add_type(atom.clone());
        }
    }
    Some(share)
}

fn infer_from_pair(
    db: &dyn MirDatabase,
    param_ty: &Type,
    arg_ty: &Type,
    template_names: &FxHashSet<Name>,
    bindings: &mut FxHashMap<Name, Type>,
    risky_fallback: &mut FxHashMap<Name, Type>,
) {
    // When the parameter is a union mixing template placeholders with concrete
    // atomics (e.g. `T|null` against `Bar|null`), the template should bind to
    // the residual after subtracting matching concrete atomics — otherwise
    // `T` ends up as `Bar|null` instead of `Bar`.
    let template_residual = compute_template_residual(param_ty, arg_ty, template_names);

    for p_atomic in &param_ty.types {
        match p_atomic {
            // Direct template placeholder: T → bind T = residual(arg_ty).
            // Only when `name` belongs to the template set actually being
            // inferred right now (`template_names`) — a nested signature
            // (e.g. a `callable(T): R` parameter, where T is the class's own
            // template and R is this method's) can carry an ALREADY-BOUND
            // template from a different declaring entity as a bare
            // `TTemplateParam` atom too. Rebinding that from the argument's
            // structure here would silently overwrite the correct binding
            // computed elsewhere (e.g. from the receiver) once the two
            // binding maps are merged. Mirrors the `template_names.contains`
            // gate the `TNamedObject` arm below already has.
            Atomic::TTemplateParam { name, .. } if template_names.contains(name) => {
                let bind = template_residual.bind_value(arg_ty);
                let own_share = template_share(db, bind, *name, param_ty, template_names);
                let bind = own_share.as_ref().unwrap_or(bind);
                if bind.types.is_empty() {
                    // Empty residual: every arg atomic was consumed by another
                    // union alternative (e.g. `class-string<T>`); nothing left
                    // for the bare template to bind.
                    continue;
                }
                // A risky (fully-explained-by-a-sibling-alternative) match
                // must not merge into `bindings` — a DIFFERENT parameter's
                // real binding for the same name lives in that same map
                // slot, and merging a risky value into it would contaminate
                // that real binding too. Route it to the fallback map
                // instead; `infer_arg_template_bindings` only consults it
                // for names nothing else ever bound.
                let target = if template_residual.is_risky() {
                    &mut *risky_fallback
                } else {
                    &mut *bindings
                };
                target
                    .entry(*name)
                    .or_insert_with(Type::empty)
                    .merge_with(bind);
            }

            // non-empty-array<K, V> matched against array<k_ty, v_ty>, array{...}
            // or a list<t_ty> (a list is a subtype of array<int, t_ty>).
            // Same inference logic as TArray below — delegates to the TArray handler.
            Atomic::TNonEmptyArray { key: pk, value: pv } => {
                for a_atomic in &arg_ty.types {
                    match a_atomic {
                        Atomic::TArray { key: ak, value: av }
                        | Atomic::TNonEmptyArray { key: ak, value: av } => {
                            infer_from_pair(db, pk, ak, template_names, bindings, risky_fallback);
                            infer_from_pair(db, pv, av, template_names, bindings, risky_fallback);
                        }
                        Atomic::TList { value: av } | Atomic::TNonEmptyList { value: av } => {
                            infer_from_pair(
                                db,
                                pk,
                                &Type::single(Atomic::TInt),
                                template_names,
                                bindings,
                                risky_fallback,
                            );
                            infer_from_pair(db, pv, av, template_names, bindings, risky_fallback);
                        }
                        Atomic::TKeyedArray {
                            properties,
                            is_open,
                            ..
                        } => {
                            let mut key_union = Type::empty();
                            let mut val_union = Type::empty();
                            for (k, prop) in properties.iter() {
                                let key_atomic = match k {
                                    ArrayKey::String(_) => Atomic::TString,
                                    ArrayKey::Int(_) => Atomic::TInt,
                                };
                                key_union.add_type(key_atomic);
                                val_union.merge_with(&prop.ty);
                            }
                            // An open shape may hold any other entry.
                            if *is_open {
                                key_union.merge_with(&Type::mixed());
                                val_union.merge_with(&Type::mixed());
                            }
                            if !key_union.types.is_empty() {
                                infer_from_pair(
                                    db,
                                    pk,
                                    &key_union,
                                    template_names,
                                    bindings,
                                    risky_fallback,
                                );
                                infer_from_pair(
                                    db,
                                    pv,
                                    &val_union,
                                    template_names,
                                    bindings,
                                    risky_fallback,
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }

            // array<K, V> matched against array<k_ty, v_ty>, array{...} or
            // list<t_ty> (a list is a subtype of array<int, t_ty>).
            Atomic::TArray { key: pk, value: pv } => {
                for a_atomic in &arg_ty.types {
                    match a_atomic {
                        Atomic::TArray { key: ak, value: av }
                        | Atomic::TNonEmptyArray { key: ak, value: av } => {
                            infer_from_pair(db, pk, ak, template_names, bindings, risky_fallback);
                            infer_from_pair(db, pv, av, template_names, bindings, risky_fallback);
                        }
                        Atomic::TList { value: av } | Atomic::TNonEmptyList { value: av } => {
                            infer_from_pair(
                                db,
                                pk,
                                &Type::single(Atomic::TInt),
                                template_names,
                                bindings,
                                risky_fallback,
                            );
                            infer_from_pair(db, pv, av, template_names, bindings, risky_fallback);
                        }
                        Atomic::TKeyedArray {
                            properties,
                            is_open,
                            ..
                        } => {
                            let mut key_union = Type::empty();
                            let mut val_union = Type::empty();
                            for (k, prop) in properties.iter() {
                                let key_atomic = match k {
                                    ArrayKey::String(_) => Atomic::TString,
                                    ArrayKey::Int(_) => Atomic::TInt,
                                };
                                key_union.add_type(key_atomic);
                                val_union.merge_with(&prop.ty);
                            }
                            // An open shape may hold any other entry.
                            if *is_open {
                                key_union.merge_with(&Type::mixed());
                                val_union.merge_with(&Type::mixed());
                            }
                            if !key_union.types.is_empty() {
                                infer_from_pair(
                                    db,
                                    pk,
                                    &key_union,
                                    template_names,
                                    bindings,
                                    risky_fallback,
                                );
                                infer_from_pair(
                                    db,
                                    pv,
                                    &val_union,
                                    template_names,
                                    bindings,
                                    risky_fallback,
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }

            // list<T> matched against list<t_ty> or a literal/keyed array whose
            // shape is a list (`array_is_list()`-true `TKeyedArray`, e.g. array
            // literals like `['a', 'b']`, which never construct `TList` directly).
            Atomic::TList { value: pv } | Atomic::TNonEmptyList { value: pv } => {
                for a_atomic in &arg_ty.types {
                    match a_atomic {
                        Atomic::TList { value: av } | Atomic::TNonEmptyList { value: av } => {
                            infer_from_pair(db, pv, av, template_names, bindings, risky_fallback);
                        }
                        Atomic::TKeyedArray {
                            properties,
                            is_list: true,
                            ..
                        } => {
                            let mut val_union = Type::empty();
                            for prop in properties.values() {
                                val_union.merge_with(&prop.ty);
                            }
                            if !val_union.types.is_empty() {
                                infer_from_pair(
                                    db,
                                    pv,
                                    &val_union,
                                    template_names,
                                    bindings,
                                    risky_fallback,
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }

            // array{0: T, 1: U} matched key-by-key against a same-shaped
            // argument (e.g. a literal array `[1, "x"]`) — infers each
            // template position independently from its corresponding key.
            // A key present in the param shape but absent from the argument's
            // has nothing to infer from and is skipped.
            Atomic::TKeyedArray {
                properties: p_props,
                ..
            } => {
                for a_atomic in &arg_ty.types {
                    if let Atomic::TKeyedArray {
                        properties: a_props,
                        ..
                    } = a_atomic
                    {
                        for (key, p_prop) in p_props.iter() {
                            if let Some(a_prop) = a_props.get(key) {
                                infer_from_pair(
                                    db,
                                    &p_prop.ty,
                                    &a_prop.ty,
                                    template_names,
                                    bindings,
                                    risky_fallback,
                                );
                            }
                        }
                    }
                }
            }

            // ClassName<T> matched against ClassName<t_ty> — or, if the bare
            // name is itself a declared template, bind it to arg_ty.
            Atomic::TNamedObject {
                fqcn: pfqcn,
                type_params: pp,
            } => {
                if pp.is_empty() && !pfqcn.contains('\\') && template_names.contains(pfqcn) {
                    let bind = template_residual.bind_value(arg_ty);
                    if bind.types.is_empty() {
                        continue; // see TTemplateParam arm above
                    }
                    // See the TTemplateParam arm above for why a risky match
                    // routes to the fallback map instead of `bindings`.
                    let target = if template_residual.is_risky() {
                        &mut *risky_fallback
                    } else {
                        &mut *bindings
                    };
                    target
                        .entry(*pfqcn)
                        .or_insert_with(Type::empty)
                        .merge_with(bind);
                    continue;
                }
                let no_params = empty_type_params();
                for a_atomic in &arg_ty.types {
                    // An enum case matches through its enum's `@implements` chain.
                    let arg_class = match a_atomic {
                        Atomic::TNamedObject { fqcn, type_params } => Some((fqcn, type_params)),
                        Atomic::TLiteralEnumCase { enum_fqcn, .. } => Some((enum_fqcn, &no_params)),
                        _ => None,
                    };
                    if let Some((afqcn, ap)) = arg_class {
                        if pfqcn == afqcn {
                            let ap = iteration_shorthand_args(afqcn, ap);
                            // A bare `ClassName` says nothing about its params, so they bind to mixed.
                            let unknown;
                            let ap = if ap.is_empty() && !pp.is_empty() {
                                unknown = vec![Type::mixed(); pp.len()];
                                &unknown[..]
                            } else {
                                &ap[..]
                            };
                            for (p_param, a_param) in pp.iter().zip(ap.iter()) {
                                infer_from_pair(
                                    db,
                                    p_param,
                                    a_param,
                                    template_names,
                                    bindings,
                                    risky_fallback,
                                );
                            }
                        } else if !pp.is_empty() {
                            // `afqcn` may be a DIFFERENT, more specific class than
                            // `pfqcn` (e.g. a param typed `Collection<T>` matched
                            // against a `TypedList<Dog>` argument where `TypedList
                            // implements Collection<T>`) — resolve what `afqcn`
                            // supplies for `pfqcn`'s own template params through
                            // its `@extends`/`@implements` chain before giving up.
                            infer_from_generic_ancestor(
                                db,
                                pfqcn.as_ref(),
                                pp,
                                afqcn.as_ref(),
                                ap,
                                template_names,
                                bindings,
                                risky_fallback,
                            );
                        }
                    }
                }
            }

            // Closure(T1, T2): R matched against Closure(t1, t2): r
            Atomic::TClosure { data: p_data } => {
                let (p_params, p_ret) = (&p_data.params, &p_data.return_type);
                for a_atomic in &arg_ty.types {
                    match a_atomic {
                        Atomic::TClosure { data: a_data } => {
                            let (a_params, a_ret) = (&a_data.params, &a_data.return_type);
                            infer_from_callable_params(
                                db,
                                p_params,
                                a_params,
                                template_names,
                                bindings,
                                risky_fallback,
                            );
                            infer_from_pair(
                                db,
                                p_ret,
                                a_ret,
                                template_names,
                                bindings,
                                risky_fallback,
                            );
                        }
                        Atomic::TCallable {
                            params: Some(a_params),
                            return_type: Some(a_ret),
                            ..
                        } => {
                            infer_from_callable_params(
                                db,
                                p_params,
                                a_params,
                                template_names,
                                bindings,
                                risky_fallback,
                            );
                            infer_from_pair(
                                db,
                                p_ret,
                                a_ret,
                                template_names,
                                bindings,
                                risky_fallback,
                            );
                        }
                        _ => {}
                    }
                }
            }

            // callable(T1, T2): R matched against callable(t1, t2): r or Closure(...)
            Atomic::TCallable {
                params: Some(p_params),
                return_type: Some(p_ret),
                ..
            } => {
                for a_atomic in &arg_ty.types {
                    match a_atomic {
                        Atomic::TCallable {
                            params: Some(a_params),
                            return_type: Some(a_ret),
                            ..
                        } => {
                            infer_from_callable_params(
                                db,
                                p_params,
                                a_params,
                                template_names,
                                bindings,
                                risky_fallback,
                            );
                            infer_from_pair(
                                db,
                                p_ret,
                                a_ret,
                                template_names,
                                bindings,
                                risky_fallback,
                            );
                        }
                        Atomic::TClosure { data: a_data } => {
                            let (a_params, a_ret) = (&a_data.params, &a_data.return_type);
                            infer_from_callable_params(
                                db,
                                p_params,
                                a_params,
                                template_names,
                                bindings,
                                risky_fallback,
                            );
                            infer_from_pair(
                                db,
                                p_ret,
                                a_ret,
                                template_names,
                                bindings,
                                risky_fallback,
                            );
                        }
                        _ => {}
                    }
                }
            }

            // A&B intersection — recurse each part against the arg. Use the
            // residual-filtered arg when the surrounding union computed one:
            // atomics consumed by sibling alternatives (e.g. `class-string<T>`)
            // must not leak into bare-template parts of the intersection.
            Atomic::TIntersection { parts } => {
                let arg = template_residual.bind_value(arg_ty);
                if arg.types.is_empty() {
                    continue;
                }
                // The outer union's residual already determined this whole
                // intersection alternative was only explained by a sibling
                // (e.g. the `null` in `(T&Countable)|null`) — that risk doesn't
                // carry through a recursive infer_from_pair call the normal
                // way (each recomputes its own residual against just the
                // intersection part, unaware of the sibling, so on its own
                // it would merge straight into `bindings` as if legitimate).
                // Recurse into a scratch map instead and fold the result into
                // the fallback map, so it's available as a last resort
                // without ever contaminating a real sibling-parameter
                // binding for the same name.
                if template_residual.is_risky() {
                    let mut scratch: FxHashMap<Name, Type> = FxHashMap::default();
                    for part in parts.iter() {
                        infer_from_pair(
                            db,
                            part,
                            arg,
                            template_names,
                            &mut scratch,
                            risky_fallback,
                        );
                    }
                    for (name, val) in scratch {
                        risky_fallback
                            .entry(name)
                            .or_insert_with(Type::empty)
                            .merge_with(&val);
                    }
                } else {
                    for part in parts.iter() {
                        infer_from_pair(db, part, arg, template_names, bindings, risky_fallback);
                    }
                }
            }

            // class-string<T> matched against class-string<SomeClass>
            Atomic::TClassString(Some(param_name)) if template_names.contains(param_name) => {
                for a_atomic in &arg_ty.types {
                    let cls_ty = match a_atomic {
                        Atomic::TClassString(Some(arg_cls)) => {
                            Some(Type::single(Atomic::TNamedObject {
                                fqcn: *arg_cls,
                                type_params: empty_type_params(),
                            }))
                        }
                        // An unbounded class-string says nothing about T: bind
                        // `object` only as an unchecked fallback.
                        Atomic::TClassString(None) => {
                            risky_fallback
                                .entry(*param_name)
                                .or_insert_with(Type::empty)
                                .merge_with(&Type::single(Atomic::TObject));
                            None
                        }
                        // A class-name-shaped string literal coerces to
                        // class-string (Psalm-style): `m::mock('Foo\Bar')`.
                        Atomic::TLiteralString(s) if literal_is_class_like(s) => {
                            Some(Type::single(Atomic::TNamedObject {
                                fqcn: Name::new(s.trim_start_matches('\\')),
                                type_params: empty_type_params(),
                            }))
                        }
                        _ => None,
                    };
                    if let Some(cls_ty) = cls_ty {
                        let entry = bindings.entry(*param_name).or_insert_with(Type::empty);
                        entry.merge_with(&cls_ty);
                    }
                }
            }

            // interface-string<T> matched against interface-string<SomeIface> or
            // class-string<SomeIface> (e.g. `SomeIface::class` types as class-string).
            Atomic::TInterfaceString(Some(param_name)) if template_names.contains(param_name) => {
                for a_atomic in &arg_ty.types {
                    let cls_ty = match a_atomic {
                        Atomic::TInterfaceString(Some(arg_cls))
                        | Atomic::TClassString(Some(arg_cls)) => {
                            Some(Type::single(Atomic::TNamedObject {
                                fqcn: *arg_cls,
                                type_params: empty_type_params(),
                            }))
                        }
                        Atomic::TInterfaceString(None) | Atomic::TClassString(None) => {
                            risky_fallback
                                .entry(*param_name)
                                .or_insert_with(Type::empty)
                                .merge_with(&Type::single(Atomic::TObject));
                            None
                        }
                        Atomic::TLiteralString(s) if literal_is_class_like(s) => {
                            Some(Type::single(Atomic::TNamedObject {
                                fqcn: Name::new(s.trim_start_matches('\\')),
                                type_params: empty_type_params(),
                            }))
                        }
                        _ => None,
                    };
                    if let Some(cls_ty) = cls_ty {
                        let entry = bindings.entry(*param_name).or_insert_with(Type::empty);
                        entry.merge_with(&cls_ty);
                    }
                }
            }

            // TConditional in param position is intentionally unsupported —
            // binding a template from a conditional type requires a constraint
            // solver that doesn't exist here.
            _ => {}
        }
    }
}

/// When a param typed `PFqcn<...pp>` is matched against an arg of a
/// DIFFERENT, more specific class `AFqcn<...ap>`, resolve what `AFqcn`
/// supplies for `PFqcn`'s own template params through its
/// `@extends`/`@implements` chain (the same chain
/// `variance_compatible_across_hierarchy` walks for subtype checks — this is
/// the analogous walk for the inference direction) and recurse `infer_from_pair`
/// on each resolved pair. A no-op if `AFqcn` isn't actually an ancestor of
/// `PFqcn`, or if `PFqcn` declares no template params of its own.
#[allow(clippy::too_many_arguments)]
fn infer_from_generic_ancestor(
    db: &dyn MirDatabase,
    pfqcn: &str,
    pp: &[Type],
    afqcn: &str,
    ap: &[Type],
    template_names: &FxHashSet<Name>,
    bindings: &mut FxHashMap<Name, Type>,
    risky_fallback: &mut FxHashMap<Name, Type>,
) {
    // A bare subclass that doesn't redeclare `@template` (`class IntBox
    // extends Box {}`) still carries its type args positioned against the
    // nearest ancestor that actually declares them — walk up to that
    // ancestor instead of finding zero templates on `pfqcn`/`afqcn`
    // themselves and discarding every bound type param (mirrors
    // `class_template_params`'s use elsewhere, e.g.
    // `call/method.rs`, `call/static_call.rs`, `expr/objects.rs`). `None`
    // (no `@template`-declaring ancestor found at all, e.g. an enum with no
    // parent to walk up to) is equivalent to an empty list here, NOT an
    // abort — `unwrap_or_default` so a template-less `afqcn` still reaches
    // `inherited_template_bindings` below for its own `@implements Iface<T>`
    // literal type args.
    let pfqcn_tps = crate::db::class_template_params(db, pfqcn).unwrap_or_default();
    if pfqcn_tps.is_empty() || !crate::db::extends_or_implements(db, afqcn, pfqcn) {
        return;
    }
    let afqcn_tps = crate::db::class_template_params(db, afqcn).unwrap_or_default();
    let ap = iteration_shorthand_args(afqcn, ap);
    let mut own_bindings: FxHashMap<Name, Type> = afqcn_tps
        .iter()
        .zip(ap.iter())
        .map(|(tp, ty)| (tp.name, ty.clone()))
        .collect();
    // An explicit but short arg list leaves the remaining params unbound.
    if !ap.is_empty() {
        for tp in afqcn_tps.iter().skip(ap.len()) {
            own_bindings.insert(
                tp.name,
                tp.default
                    .as_deref()
                    .or(tp.bound.as_deref())
                    .cloned()
                    .unwrap_or_else(Type::mixed),
            );
        }
    }
    let ancestor_bindings = crate::db::inherited_template_bindings(db, afqcn, &own_bindings);
    let unbound = unbound_ancestor_templates(db, afqcn, &own_bindings);
    for (p_param, tp) in pp.iter().zip(pfqcn_tps.iter()) {
        let Some(resolved) = ancestor_bindings.get(&tp.name) else {
            continue;
        };
        let resolved = &resolved.substitute_templates(&unbound);
        infer_from_pair(
            db,
            p_param,
            resolved,
            template_names,
            bindings,
            risky_fallback,
        );
    }
}

/// Templates of `afqcn`'s ancestors that `own_bindings` doesn't supply (a
/// non-generic class implementing a generic interface), mapped to their
/// bound or `mixed` so the raw template atoms don't leak into inferred bindings.
fn unbound_ancestor_templates(
    db: &dyn MirDatabase,
    afqcn: &str,
    own_bindings: &FxHashMap<Name, Type>,
) -> FxHashMap<Name, Type> {
    let ancestors = crate::db::class_ancestors_by_fqcn(db, crate::db::Fqcn::from_str(db, afqcn));
    let mut unbound = FxHashMap::default();
    for ancestor in ancestors.iter().filter(|a| a.as_ref() != afqcn) {
        let Some(tps) = crate::db::declared_template_params(db, ancestor) else {
            continue;
        };
        for tp in tps.iter().filter(|tp| !own_bindings.contains_key(&tp.name)) {
            unbound
                .entry(tp.name)
                .or_insert_with(|| tp.bound.as_deref().cloned().unwrap_or_else(Type::mixed));
        }
    }
    unbound
}

/// The one-arg `Generator<V>` / `Iterator<V>` shorthand names the value type; the key is `mixed`.
fn iteration_shorthand_args<'a>(fqcn: &str, args: &'a [Type]) -> std::borrow::Cow<'a, [Type]> {
    let bare = fqcn.trim_start_matches('\\');
    let is_iteration_type = ["Generator", "Iterator", "IteratorAggregate", "Traversable"]
        .iter()
        .any(|n| bare.eq_ignore_ascii_case(n));
    match args {
        [value] if is_iteration_type => std::borrow::Cow::Owned(vec![Type::mixed(), value.clone()]),
        _ => std::borrow::Cow::Borrowed(args),
    }
}
