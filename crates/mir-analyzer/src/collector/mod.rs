//! Definition collector.
//!
//! Visits every top-level declaration in the AST and produces a `StubSlice`
//! containing class, function, and constant signatures. No type inference
//! happens here.

use crate::ast_ext::ByteStringExt as _;
use crate::ast_ext::NameBareExt as _;
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::Arc;

use std::ops::ControlFlow;

use php_ast::ast::Visibility as AstVisibility;
use php_ast::owned::visitor::{walk_owned_program, OwnedVisitor};
use php_ast::owned::{Program, StmtKind};

use crate::expr::helpers::{as_concat_str, is_non_empty_when_concat};
use crate::parser::{name_to_string_owned, type_from_hint_owned};
use crate::php_version::PhpVersion;
use mir_codebase::definitions::{
    wrap_return_type, wrap_template_bound, Assertion, DeclaredParam, MethodDef, PropertyDef,
    StubSlice, TemplateParam, Visibility,
};
use mir_issues::{Issue, IssueBuffer};
use mir_types::{union::atomic_subtype, Atomic, Location, Name, Type};

mod annotation;
mod class;
mod r#enum;
pub(crate) use mutation_free::{expr_has_visible_side_effect, has_visible_side_effect};
pub(crate) use r#enum::{enum_case_value_key, php_value_type_name};
pub(crate) use resolution::fill_self_static_parent;
pub(crate) mod function;
mod global_writes;
mod interface;
mod literal_types;
mod mutation_free;
pub(crate) mod resolution;
mod r#trait;
mod version_attrs;

// ---------------------------------------------------------------------------
// Profiling counters for scalar type frequency
// ---------------------------------------------------------------------------

pub(crate) static SCALAR_PARAM_COUNT: AtomicUsize = AtomicUsize::new(0);
pub(crate) static COMPLEX_PARAM_COUNT: AtomicUsize = AtomicUsize::new(0);
pub(crate) static PARAM_WITH_DEFAULT: AtomicUsize = AtomicUsize::new(0);

/// `@param X[] ...$x` on an untyped (or `array`) variadic describes each argument,
/// so store the collected `list<X[]>`. With a non-array native hint, `X[]` is the
/// legacy spelling of the collected array and stays as-is. Likewise `list<S>` on a
/// native `array ...$x` describes each argument when `S` is a non-array scalar, since
/// the aggregate reading would contradict the native hint.
fn per_argument_variadic_doc_type(
    is_variadic: bool,
    native_ty: Option<&Type>,
    doc_raw: Option<&str>,
    doc_ty: Type,
) -> Type {
    let shorthand = is_variadic
        && doc_raw.is_some_and(|r| r.ends_with("[]"))
        && matches!(doc_ty.types.as_slice(), [Atomic::TArray { .. }])
        && native_ty.is_none_or(|n| n.types.iter().any(|a| a.is_array()));
    let scalar_elements_on_array_hint =
        is_variadic && native_ty.is_some_and(|n| n.types.iter().all(|a| a.is_array())) && {
            let element = crate::generic::variadic_element_type(&doc_ty);
            !std::ptr::eq(element, &doc_ty)
                && element
                    .types
                    .iter()
                    .all(|a| a.is_definitely_non_object() && !a.is_array())
        };
    if !shorthand && !scalar_elements_on_array_hint {
        return doc_ty;
    }
    Type::single(Atomic::TList {
        value: Box::new(doc_ty),
    })
}

/// Check if a Type is a simple scalar type (for profiling).
fn is_simple_scalar(u: &Type) -> bool {
    if u.possibly_undefined || u.from_docblock || u.types.len() != 1 {
        return false;
    }
    use mir_types::atomic::Atomic;
    matches!(
        &u.types[0],
        Atomic::TString
            | Atomic::TInt
            | Atomic::TFloat
            | Atomic::TIntegralFloat
            | Atomic::TBool
            | Atomic::TMixed
            | Atomic::TNull
            | Atomic::TVoid
            | Atomic::TNever
    )
}

/// Returns `true` when the native PHP hint is a single concrete scalar (bool/int/float/string)
/// whose scalar family is completely absent from the docblock type.
///
/// Used at collection time (no DB needed) to detect `@param int $x` + `bool $x` style
/// contradictions where the docblock has a *different* scalar family than the hint.
/// In that case the PHP hint is the runtime truth and should take precedence.
///
/// Does NOT fire when the docblock is a refinement of the hint (e.g. `positive-int` + `int`
/// hint, or `non-empty-string` + `string` hint): a refinement always contains atoms from the
/// same family, so `docblock_contains_hint_family` would be true and this returns false.
fn in_bool_family(a: &mir_types::atomic::Atomic) -> bool {
    use mir_types::atomic::Atomic;
    matches!(a, Atomic::TBool | Atomic::TTrue | Atomic::TFalse)
}
fn in_int_family(a: &mir_types::atomic::Atomic) -> bool {
    use mir_types::atomic::Atomic;
    matches!(
        a,
        Atomic::TInt
            | Atomic::TLiteralInt(_)
            | Atomic::TIntRange { .. }
            | Atomic::TPositiveInt
            | Atomic::TNegativeInt
            | Atomic::TNonNegativeInt
            | Atomic::TRefinedInt(_)
    )
}
fn in_float_family(a: &mir_types::atomic::Atomic) -> bool {
    use mir_types::atomic::Atomic;
    matches!(a, Atomic::TFloat | Atomic::TLiteralFloat(_, _))
}
fn in_string_family(a: &mir_types::atomic::Atomic) -> bool {
    use mir_types::atomic::Atomic;
    matches!(
        a,
        Atomic::TString
            | Atomic::TLiteralString(_)
            | Atomic::TClassString(_)
            | Atomic::TInterfaceString(_)
            | Atomic::TNumericString
    )
}
fn is_any_scalar_family(a: &mir_types::atomic::Atomic) -> bool {
    in_bool_family(a) || in_int_family(a) || in_float_family(a) || in_string_family(a)
}

/// When `native` is a single concrete scalar (int/string/bool/float), returns
/// the family-membership check for that scalar's family. `None` when native
/// isn't such a type (no family-based conflict is detectable).
fn native_scalar_family(native: &Type) -> Option<fn(&mir_types::atomic::Atomic) -> bool> {
    if native.types.len() != 1 {
        return None;
    }
    Some(match &native.types[0] {
        a if in_bool_family(a) => in_bool_family,
        a if in_int_family(a) => in_int_family,
        a if in_float_family(a) => in_float_family,
        a if in_string_family(a) => in_string_family,
        _ => return None,
    })
}

/// True when `hooks` declares a `get` hook with no accompanying `set` hook —
/// the property is then virtual (no backing storage, never assignable), so
/// it can never be "left uninitialized" by a constructor. A `set` hook (with
/// or without `get`) means the property is backed and can still be.
/// PHP 8 makes every class or interface declaring `__toString()` implement `Stringable`.
pub(crate) fn add_implicit_stringable(
    supertypes: &mut Vec<Arc<str>>,
    own_methods: &mir_codebase::definitions::MemberMap<Arc<mir_codebase::definitions::MethodDef>>,
    fqcn: &str,
) {
    if own_methods.get("__tostring").is_none()
        || fqcn.eq_ignore_ascii_case("Stringable")
        || supertypes.iter().any(|s| {
            s.trim_start_matches('\\')
                .eq_ignore_ascii_case("Stringable")
        })
    {
        return;
    }
    supertypes.push(Arc::from("Stringable"));
}

pub(crate) fn is_get_only_hook(hooks: &[php_ast::owned::PropertyHook]) -> bool {
    use php_ast::ast::PropertyHookKind;
    !hooks.is_empty()
        && hooks
            .iter()
            .all(|h| matches!(h.kind, PropertyHookKind::Get))
}

/// Magic methods PHP calls from outside the class, so it warns unless they are public.
fn is_public_magic_method(name: &str) -> bool {
    [
        "__get",
        "__set",
        "__isset",
        "__unset",
        "__call",
        "__callStatic",
        "__toString",
        "__invoke",
        "__debugInfo",
        "__serialize",
        "__unserialize",
        "__sleep",
        "__wakeup",
        "__set_state",
    ]
    .iter()
    .any(|magic| name.eq_ignore_ascii_case(magic))
}

/// [`PropertyDef::abstract_hooks`](mir_codebase::definitions::PropertyDef::abstract_hooks) bits.
pub(crate) fn abstract_hooks(hooks: &[php_ast::owned::PropertyHook]) -> u8 {
    hooks
        .iter()
        .filter(|h| matches!(h.body, php_ast::owned::PropertyHookBody::Abstract))
        .map(|h| hook_bit(h.kind))
        .fold(0, |acc, bit| acc | bit)
}

fn hook_bit(kind: php_ast::ast::PropertyHookKind) -> u8 {
    use php_ast::ast::PropertyHookKind;
    match kind {
        PropertyHookKind::Get => 1,
        PropertyHookKind::Set => 2,
        _ => 0,
    }
}

/// The docblock type describes only values the native hint rules out, so the hint wins:
/// another scalar family, `null`, an array or an object for a non-null scalar, an object for
/// an array, or vice versa, or only scalars for an object.
pub(crate) fn docblock_contradicts_native(native: &Type, doc: &Type) -> bool {
    if doc.types.is_empty() {
        return false;
    }
    let is_array = |a: &Atomic| {
        matches!(
            a,
            Atomic::TArray { .. }
                | Atomic::TNonEmptyArray { .. }
                | Atomic::TList { .. }
                | Atomic::TNonEmptyList { .. }
                | Atomic::TKeyedArray { .. }
        )
    };
    let is_object = |a: &Atomic| match a {
        Atomic::TNamedObject { fqcn, .. } => !fqcn.starts_with(IMPORT_PLACEHOLDER_PREFIX),
        a => matches!(a, Atomic::TObject),
    };
    match native.types.as_slice() {
        [n] if is_array(n) => return doc.types.iter().all(is_object),
        [n] if is_object(n) => {
            return doc.types.iter().all(is_array)
                || scalar_docblock_contradicts_object(native, doc)
        }
        _ => {}
    }
    let Some(family_check) = native_scalar_family(native) else {
        return false;
    };
    // `Class::*` constant refs resolve later, possibly to scalars.
    let non_scalar = |a: &Atomic| {
        is_array(a)
            || (is_object(a)
                && !matches!(a, Atomic::TNamedObject { fqcn, .. } if fqcn.contains("::")))
    };
    if doc.types.iter().any(non_scalar)
        && doc
            .types
            .iter()
            .all(|a| non_scalar(a) || matches!(a, Atomic::TNull))
    {
        return true;
    }
    // Docblock must contain ONLY scalar atoms from other families or null (no mixed/object
    // that could be a union refinement, and none from the hint's own family).
    doc.types.iter().any(is_any_scalar_family)
        && doc
            .types
            .iter()
            .all(|a| matches!(a, Atomic::TNull) || (is_any_scalar_family(a) && !family_check(a)))
}

/// An untyped parameter defaulting to `null` can hold `null` whatever its docblock says.
pub(crate) fn add_null_default(
    doc: &mut Type,
    native: Option<&Type>,
    default: Option<&php_ast::owned::Expr>,
) {
    if native.is_none()
        && !doc.is_mixed()
        && default.is_some_and(|d| matches!(d.kind, php_ast::owned::ExprKind::Null))
    {
        doc.add_type(Atomic::TNull);
    }
}

/// A docblock of only scalars (and `null`) for a native class type.
pub(crate) fn scalar_docblock_contradicts_object(native: &Type, doc: &Type) -> bool {
    matches!(native.types.as_slice(), [Atomic::TNamedObject { fqcn, .. }] if !fqcn.starts_with(IMPORT_PLACEHOLDER_PREFIX))
        && doc.types.iter().any(is_any_scalar_family)
        && doc
            .types
            .iter()
            .all(|a| matches!(a, Atomic::TNull) || is_any_scalar_family(a))
}

/// When `native` is a concrete scalar and `doc` contains scalar atoms from a
/// DIFFERENT family, those atoms describe a value the native hint can never
/// actually hold at runtime — PHP enforces the native hint, so it's the
/// runtime truth. Strips such foreign atoms from `doc` (keeping any
/// same-family or non-scalar atoms, e.g. `null`, untouched), falling back to
/// `native` entirely when nothing scalar-compatible survives. Returns `doc`
/// unchanged when `native` isn't a single concrete scalar (no conflict is
/// detectable this way) or when nothing needed stripping.
pub(crate) fn resolve_docblock_scalar_conflict(native: &Type, doc: Type) -> Type {
    let doc = iterable_docblock_arrays(native, strip_docblock_resource(native, doc));
    let Some(family_check) = native_scalar_family(native) else {
        return doc;
    };
    let has_foreign_scalar = doc
        .types
        .iter()
        .any(|a| is_any_scalar_family(a) && !family_check(a));
    if !has_foreign_scalar {
        return doc;
    }
    let mut filtered = Type::empty();
    filtered.from_docblock = doc.from_docblock;
    filtered.possibly_undefined = doc.possibly_undefined;
    for a in doc.types.iter() {
        if !is_any_scalar_family(a) || family_check(a) {
            filtered.add_type(a.clone());
        }
    }
    if filtered.types.is_empty() {
        native.clone()
    } else {
        filtered
    }
}

/// `T[]` on a native `iterable` means `iterable<T>`: each docblock array also admits a `Traversable`.
fn iterable_docblock_arrays(native: &Type, mut doc: Type) -> Type {
    let traversable = native.types.iter().find_map(|a| match a {
        Atomic::TNamedObject { fqcn, .. }
            if fqcn
                .as_ref()
                .trim_start_matches('\\')
                .eq_ignore_ascii_case("Traversable") =>
        {
            Some(*fqcn)
        }
        _ => None,
    });
    let Some(traversable) = traversable else {
        return doc;
    };
    if !native
        .types
        .iter()
        .any(|a| matches!(a, Atomic::TArray { .. }))
        || doc
            .types
            .iter()
            .any(|a| !matches!(a, Atomic::TArray { .. } | Atomic::TNull))
    {
        return doc;
    }
    let traversables: Vec<Atomic> = doc
        .types
        .iter()
        .filter_map(|a| match a {
            Atomic::TArray { key, value } => Some(Atomic::TNamedObject {
                fqcn: traversable,
                type_params: mir_types::union::vec_to_type_params(vec![
                    (**key).clone(),
                    (**value).clone(),
                ]),
            }),
            _ => None,
        })
        .collect();
    for t in traversables {
        doc.add_type(t);
    }
    doc
}

/// A docblock `resource` beside a native class type predates the class that replaced the
/// resource (stubs' `@return resource|false` on `: CurlHandle|false`).
pub(crate) fn strip_docblock_resource(native: &Type, mut doc: Type) -> Type {
    if !native
        .types
        .iter()
        .any(|a| matches!(a, Atomic::TNamedObject { .. } | Atomic::TObject))
        || native
            .types
            .iter()
            .any(|a| matches!(a, Atomic::TMixed | Atomic::TResource))
        || !doc
            .types
            .iter()
            .any(|a| matches!(a, Atomic::TResource | Atomic::TOpenResource))
    {
        return doc;
    }
    doc.types
        .retain(|a| !matches!(a, Atomic::TResource | Atomic::TOpenResource));
    if doc.types.is_empty() {
        native.clone()
    } else {
        doc
    }
}

/// A native `?Type` hint's nullability is PHP-enforced — always a real
/// possible runtime value — but a `@param` docblock that omits `null`
/// (`@param object $x` alongside a native `?object $x` hint) silently
/// dropped it entirely, since the docblock type otherwise wins outright over
/// the native hint. `resolve_docblock_scalar_conflict` above already guards
/// the scalar family case for a conflicting (non-null) atom; this is the
/// non-scalar counterpart, specifically for the null atom, since a scalar
/// hint's own family-conflict guard doesn't touch nullability at all. Unions
/// `TNull` back in when the native hint has it and the docblock doesn't;
/// otherwise returns `doc` unchanged.
pub(crate) fn preserve_native_nullability(native: &Type, mut doc: Type) -> Type {
    if native.is_nullable() && !doc.is_nullable() {
        doc.add_type(Atomic::TNull);
    }
    doc
}

/// The stub docblock type when it refines the `#[LanguageLevelTypeAware]` type, else the attribute's.
pub(crate) fn refine_version_attr_type(
    attr: Type,
    doc: Option<Type>,
    template_params: &[TemplateParam],
) -> Type {
    let Some(doc) = doc else { return attr };
    let mut doc = strip_docblock_resource(&attr, doc);
    // A docblock's `|false` that the attribute's version dropped (PHP 8 throws instead).
    if !attr
        .types
        .iter()
        .any(|a| matches!(a, Atomic::TFalse | Atomic::TBool | Atomic::TMixed))
    {
        doc.types.retain(|a| !matches!(a, Atomic::TFalse));
    }
    if doc.is_empty() || doc.types.iter().any(|a| matches!(a, Atomic::TMixed)) {
        return attr;
    }
    let bounds: FxHashMap<Name, Type> = template_params
        .iter()
        .map(|tp| {
            let bound = tp.bound.as_deref().cloned().unwrap_or_else(Type::mixed);
            (tp.name, bound)
        })
        .collect();
    let erased = doc.substitute_templates(&bounds);
    // A docblock missing one of the attribute's atoms predates that version's widening.
    let covers_attr = attr
        .types
        .iter()
        .all(|a| matches!(a, Atomic::TNull) || erased.types.iter().any(|d| atomic_subtype(d, a)));
    // A docblock that only restates the attribute type stays native, like a hint.
    let restates_attr = erased == doc
        && doc.types.len() == attr.types.len()
        && doc.types.iter().all(|d| attr.types.contains(d));
    if covers_attr && !restates_attr && erased.is_subtype_structural(&attr) {
        preserve_native_nullability(&attr, doc)
    } else {
        attr
    }
}

/// In a bundled stub, a by-ref param with a default or without a native type,
/// and with no `@param-out`, is an out-param: PHP's arginfo leaves such params
/// untyped and never checks the incoming value (`preg_match($p, $s, $matches)`
/// with a string `$matches`, `openssl_sign($d, $sig, $k)` with a null `$sig`).
/// Its declared type only describes what the call writes back, so it moves to
/// the out-type and the in-type becomes `mixed`. In/out params that read the
/// incoming value declare `@param-out` explicitly and keep their type. A
/// template-typed param is left alone, so an unbound template is still never
/// written back.
pub(crate) fn stub_out_param_types(
    file: &str,
    by_ref: bool,
    has_default: bool,
    has_native_type: bool,
    ty: Option<Type>,
    out_ty: Option<Type>,
) -> (Option<Type>, Option<Type>) {
    if by_ref
        && (has_default || !has_native_type)
        && out_ty.is_none()
        && ty
            .as_ref()
            .is_some_and(|t| !crate::call::has_unbound_template(t))
        && crate::stubs::is_stub_path(file)
    {
        (Some(Type::mixed()), ty)
    } else {
        (ty, out_ty)
    }
}

/// True for type keywords/pseudo-types that must never be namespace-
/// qualified (even as TNamedObject, e.g. inside generic params). Delegates to
/// the docblock parser's keyword table, the single source of truth.
/// Case-insensitive, tolerates
/// one leading `\`.
fn is_php_builtin_type(name: &str) -> bool {
    crate::parser::docblock::is_docblock_type_keyword(name)
}

/// `@` can't start a real class name, so a placeholder never collides with one.
pub(crate) const IMPORT_PLACEHOLDER_PREFIX: &str = "@import-type ";

/// Stand-in for `@psalm-import-type original from from_class` when the source
/// class-like lives in another file; see [`import_placeholder_parts`].
pub(crate) fn import_placeholder(from_class: &str, original: &str) -> Type {
    Type::single(mir_types::Atomic::TNamedObject {
        fqcn: format!("{IMPORT_PLACEHOLDER_PREFIX}{from_class}::{original}")
            .as_str()
            .into(),
        type_params: Default::default(),
    })
}

/// `(from_class, original)` if `ty` is exactly an [`import_placeholder`].
pub(crate) fn import_placeholder_parts(ty: &Type) -> Option<(&str, &str)> {
    match ty.types.as_slice() {
        [mir_types::Atomic::TNamedObject { fqcn, type_params }] if type_params.is_empty() => fqcn
            .as_str()
            .strip_prefix(IMPORT_PLACEHOLDER_PREFIX)?
            .split_once("::"),
        _ => None,
    }
}

/// Substitute alias names in `union` with their pre-built definitions.
/// Does not touch FQN resolution; that is left to the caller's resolution pass.
///
/// Generic over the alias map's key type so both the collector's in-progress
/// `FxHashMap<String, Type>` and a class-like's already-built
/// `FxHashMap<Arc<str>, Type>` (`ClassLike::type_aliases`) can be passed
/// without cloning keys.
pub(crate) fn expand_aliases_only<K>(union: Type, aliases: &FxHashMap<K, Type>) -> Type
where
    K: std::borrow::Borrow<str> + std::hash::Hash + Eq,
{
    if aliases.is_empty() {
        return union;
    }
    let from_docblock = union.from_docblock;
    let mut result = Type::empty();
    result.possibly_undefined = union.possibly_undefined;
    result.from_docblock = from_docblock;
    for atomic in union.types {
        result.merge_with(&expand_aliases_in_atomic(atomic, aliases));
    }
    result
}

/// Expand a single atomic, returning the (possibly multi-atom) `Type` it
/// contributes. A bare (non-parameterized) `TNamedObject` matching an alias
/// name substitutes the alias's own definition directly. Anything else is
/// rebuilt with alias references in its OWN nested types (a generic type
/// argument, an array's key/value type, a shape property's type, an
/// intersection member) recursively expanded, so `Box<IntList>` and
/// `IntListList = array<IntList>` expand too.
fn expand_aliases_in_atomic<K>(atomic: mir_types::Atomic, aliases: &FxHashMap<K, Type>) -> Type
where
    K: std::borrow::Borrow<str> + std::hash::Hash + Eq,
{
    use mir_types::Atomic;
    match atomic {
        Atomic::TNamedObject {
            ref fqcn,
            ref type_params,
        } if type_params.is_empty() => {
            if let Some(alias_ty) = aliases.get(fqcn.as_ref()) {
                alias_ty.clone()
            } else {
                Type::single(atomic)
            }
        }
        Atomic::TNamedObject { fqcn, type_params } => Type::single(Atomic::TNamedObject {
            fqcn,
            type_params: type_params
                .iter()
                .map(|t| expand_aliases_only(t.clone(), aliases))
                .collect(),
        }),
        Atomic::TArray { key, value } => Type::single(Atomic::TArray {
            key: Box::new(expand_aliases_only(*key, aliases)),
            value: Box::new(expand_aliases_only(*value, aliases)),
        }),
        Atomic::TKeyOf { target } => Type::single(Atomic::TKeyOf {
            target: Box::new(expand_aliases_only(*target, aliases)),
        }),
        Atomic::TValueOf { target } => Type::single(Atomic::TValueOf {
            target: Box::new(expand_aliases_only(*target, aliases)),
        }),
        Atomic::TNonEmptyArray { key, value } => Type::single(Atomic::TNonEmptyArray {
            key: Box::new(expand_aliases_only(*key, aliases)),
            value: Box::new(expand_aliases_only(*value, aliases)),
        }),
        Atomic::TList { value } => Type::single(Atomic::TList {
            value: Box::new(expand_aliases_only(*value, aliases)),
        }),
        Atomic::TNonEmptyList { value } => Type::single(Atomic::TNonEmptyList {
            value: Box::new(expand_aliases_only(*value, aliases)),
        }),
        Atomic::TKeyedArray {
            properties,
            is_open,
            is_list,
        } => {
            let properties = properties.map_types(|ty| expand_aliases_only(ty.clone(), aliases));
            Type::single(Atomic::TKeyedArray {
                properties: Arc::new(properties),
                is_open,
                is_list,
            })
        }
        Atomic::TIntersection { parts } => Type::single(Atomic::TIntersection {
            parts: parts
                .iter()
                .map(|t| expand_aliases_only(t.clone(), aliases))
                .collect(),
        }),
        // `callable(T): R` / `Closure(T): R` — an alias used as a param or
        // return type inside one of these signatures (`@param
        // Closure(): IntList $factory`) expands too.
        Atomic::TCallable {
            params,
            return_type,
            is_pure,
        } => Type::single(Atomic::TCallable {
            params: params.map(|ps| {
                ps.iter()
                    .map(|p| mir_types::atomic::FnParam {
                        ty: p.ty.as_ref().map(|t| {
                            mir_types::compact::SimpleType::from_union(expand_aliases_only(
                                t.to_union(),
                                aliases,
                            ))
                        }),
                        out_ty: p.out_ty.as_ref().map(|t| {
                            mir_types::compact::SimpleType::from_union(expand_aliases_only(
                                t.to_union(),
                                aliases,
                            ))
                        }),
                        ..p.clone()
                    })
                    .collect::<Vec<_>>()
                    .into()
            }),
            return_type: return_type.map(|rt| Box::new(expand_aliases_only(*rt, aliases))),
            is_pure,
        }),
        Atomic::TClosure { data } => Type::single(Atomic::TClosure {
            data: Box::new(mir_types::atomic::ClosureData {
                params: data
                    .params
                    .iter()
                    .map(|p| mir_types::atomic::FnParam {
                        ty: p.ty.as_ref().map(|t| {
                            mir_types::compact::SimpleType::from_union(expand_aliases_only(
                                t.to_union(),
                                aliases,
                            ))
                        }),
                        out_ty: p.out_ty.as_ref().map(|t| {
                            mir_types::compact::SimpleType::from_union(expand_aliases_only(
                                t.to_union(),
                                aliases,
                            ))
                        }),
                        ..p.clone()
                    })
                    .collect::<Vec<_>>()
                    .into_boxed_slice(),
                return_type: expand_aliases_only(data.return_type, aliases),
                this_type: data.this_type.map(|t| expand_aliases_only(t, aliases)),
                is_pure: data.is_pure,
                is_static: data.is_static,
                rejects_surplus_args: data.rejects_surplus_args,
                is_impure: data.is_impure,
            }),
        }),
        // `@return ($param is X ? A : B)` — a type alias used in either
        // branch (or the subject) of a conditional return type never expanded
        // at all, since no arm here recursed into `TConditional`; it fell
        // through to the `other` catch-all below, leaking the raw
        // unexpanded alias atom into the resolved branch type.
        Atomic::TConditional { data } => Type::single(Atomic::TConditional {
            data: Box::new(mir_types::atomic::ConditionalData {
                param_name: data.param_name,
                subject: expand_aliases_only(data.subject, aliases),
                if_true: expand_aliases_only(data.if_true, aliases),
                if_false: expand_aliases_only(data.if_false, aliases),
            }),
        }),
        // `parse_type_string` resolves the bare words `self`/`static`/`parent`
        // to these keyword sentinels (empty `fqcn`, filled in later at the
        // use site) BEFORE any alias table exists to consult — an alias
        // named after one of them (`@psalm-type Parent = Foo`) never reaches
        // the `TNamedObject` arm above at all. Case-insensitive: PHP's own
        // keywords are case-insensitive, and by this point the original
        // spelling is gone.
        Atomic::TSelf { .. } => keyword_alias_or(atomic, "self", aliases),
        Atomic::TParent { .. } => keyword_alias_or(atomic, "parent", aliases),
        Atomic::TStaticObject { ref fqcn } if fqcn.as_ref().is_empty() => {
            keyword_alias_or(atomic, "static", aliases)
        }
        other => Type::single(other),
    }
}

/// An alias whose name case-insensitively matches `keyword` wins over the
/// keyword's own sentinel atom; otherwise the sentinel passes through
/// unchanged.
fn keyword_alias_or<K>(
    atomic: mir_types::Atomic,
    keyword: &str,
    aliases: &FxHashMap<K, Type>,
) -> Type
where
    K: std::borrow::Borrow<str> + std::hash::Hash + Eq,
{
    aliases
        .iter()
        .find(|(k, _)| (*k).borrow().eq_ignore_ascii_case(keyword))
        .map(|(_, v)| v.clone())
        .unwrap_or_else(|| Type::single(atomic))
}

/// Print profiling statistics for type collection.
pub(crate) fn print_collector_stats() {
    let scalar = SCALAR_PARAM_COUNT.load(Relaxed);
    let complex = COMPLEX_PARAM_COUNT.load(Relaxed);
    let with_default = PARAM_WITH_DEFAULT.load(Relaxed);
    let total = scalar + complex;
    let scalar_pct = if total > 0 {
        (scalar as f64 / total as f64) * 100.0
    } else {
        0.0
    };
    eprintln!("  [collector stats]");
    eprintln!("    scalar params:        {} ({:.1}%)", scalar, scalar_pct);
    eprintln!("    complex params:       {}", complex);
    eprintln!("    params with default:  {}", with_default);
}

// ---------------------------------------------------------------------------
// Constant value inference
// ---------------------------------------------------------------------------

/// Infer the type of a constant value from its AST expression (owned AST).
/// This handles literal values like integers, strings, etc. used in define().
///
/// `collector` is consulted only for the `ClassConstAccess` arm (`Foo::BAR`),
/// to resolve the class-like being collected (`self::`, `parent::`, its own
/// name) or a same-file, already-collected enum case/constant — this
/// collector has no cross-file or database access, so a reference to a class
/// declared later in the file, or in a different file, still falls through to
/// `None` (the pre-existing `mixed` fallback), same as today.
pub(super) fn infer_const_value(
    collector: &DefinitionCollector,
    expr_kind: &php_ast::owned::ExprKind,
) -> Option<Type> {
    use php_ast::ast::{BinaryOp, UnaryPrefixOp};

    match expr_kind {
        php_ast::owned::ExprKind::Int(i) => Some(Type::single(Atomic::TLiteralInt(*i))),
        php_ast::owned::ExprKind::String(s) => Some(Type::single(Atomic::TLiteralString(
            Arc::from(&*s.to_text()),
        ))),
        php_ast::owned::ExprKind::Float(_f) => Some(Type::single(Atomic::TFloat)),
        php_ast::owned::ExprKind::Bool(_b) => Some(Type::single(Atomic::TBool)),
        php_ast::owned::ExprKind::Null => Some(Type::single(Atomic::TNull)),
        // For unary expressions like -1, try to evaluate them
        php_ast::owned::ExprKind::UnaryPrefix(u) => match u.op {
            UnaryPrefixOp::Negate => match &u.operand.kind {
                php_ast::owned::ExprKind::Int(i) => Some(Type::single(Atomic::TLiteralInt(-i))),
                php_ast::owned::ExprKind::Float(_) => Some(Type::single(Atomic::TFloat)),
                _ => None,
            },
            UnaryPrefixOp::Plus => {
                if let php_ast::owned::ExprKind::Int(i) = &u.operand.kind {
                    Some(Type::single(Atomic::TLiteralInt(*i)))
                } else {
                    None
                }
            }
            _ => None,
        },
        php_ast::owned::ExprKind::Parenthesized(inner) => infer_const_value(collector, &inner.kind),
        // A literal array constant (`const array D = [',', ';', "\t"];`) gets
        // the same keyed-shape/list treatment an inline array literal already
        // gets from `expr/arrays.rs::analyze_array` — building it here (rather
        // than through that function, which needs a live `FlowState` for
        // diagnostics/taint that a compile-time constant expression has no use
        // for) is what lets `self::D` retain its element count and per-element
        // literal types instead of widening to a bare `array`. Bails to `None`
        // (falls back to the native `array` hint, same as today) on anything
        // not fully resolvable at compile time: a spread, a by-ref element, a
        // non-literal key, or any element value that isn't itself inferable.
        php_ast::owned::ExprKind::Array(elements) => {
            use mir_types::atomic::{ArrayKey, KeyedProperty};
            let mut keyed_props: mir_types::KeyedProperties = mir_types::KeyedProperties::default();
            let mut is_list = true;
            let mut next_int_key: i64 = 0;
            for elem in elements.iter() {
                if elem.is_spread() || elem.is_by_ref() {
                    return None;
                }
                let value_ty = infer_const_value(collector, &elem.value().kind)?;
                let key = if let Some(key_expr) = &elem.key {
                    is_list = false;
                    match infer_const_value(collector, &key_expr.kind)?
                        .types
                        .as_slice()
                    {
                        [Atomic::TLiteralString(s)] => ArrayKey::String(s.clone()),
                        [Atomic::TLiteralInt(i)] => {
                            next_int_key = *i + 1;
                            ArrayKey::Int(*i)
                        }
                        _ => return None,
                    }
                } else {
                    let k = ArrayKey::Int(next_int_key);
                    next_int_key += 1;
                    k
                };
                keyed_props.insert(
                    key,
                    KeyedProperty {
                        ty: value_ty,
                        optional: false,
                    },
                );
            }
            Some(Type::single(Atomic::TKeyedArray {
                properties: Arc::new(keyed_props),
                is_open: false,
                is_list,
            }))
        }
        // Idiomatic bitflag declarations (`const FLAG_A = 1 << 0;`) and other
        // literal-int arithmetic. Only evaluated when both operands are
        // themselves literal ints, so `self::OTHER_CONST | 1` still falls
        // through to `None` rather than guessing.
        php_ast::owned::ExprKind::Binary(b) if b.op == BinaryOp::Concat => {
            let left = infer_const_value(collector, &b.left.kind);
            let right = infer_const_value(collector, &b.right.kind);
            if let (Some(l), Some(r)) = (
                left.as_ref().and_then(as_concat_str),
                right.as_ref().and_then(as_concat_str),
            ) {
                let combined = format!("{l}{r}");
                if combined.len() <= 1000 {
                    return Some(Type::single(Atomic::TLiteralString(combined.into())));
                }
            }
            // One non-empty side suffices even when the other is unresolvable.
            [left, right]
                .iter()
                .flatten()
                .any(is_non_empty_when_concat)
                .then(|| Type::single(Atomic::TNonEmptyString))
        }
        php_ast::owned::ExprKind::Binary(b) => {
            let as_int = |t: Type| -> Option<i64> {
                (t.types.len() == 1)
                    .then(|| match t.types[0] {
                        Atomic::TLiteralInt(n) => Some(n),
                        _ => None,
                    })
                    .flatten()
            };
            let l = as_int(infer_const_value(collector, &b.left.kind)?)?;
            let r = as_int(infer_const_value(collector, &b.right.kind)?)?;
            let result = match b.op {
                BinaryOp::BitwiseOr => Some(l | r),
                BinaryOp::BitwiseAnd => Some(l & r),
                BinaryOp::BitwiseXor => Some(l ^ r),
                BinaryOp::ShiftLeft => Some(l.checked_shl(u32::try_from(r).ok()?)?),
                BinaryOp::ShiftRight => Some(l.checked_shr(u32::try_from(r).ok()?)?),
                BinaryOp::Add => l.checked_add(r),
                BinaryOp::Sub => l.checked_sub(r),
                BinaryOp::Mul => l.checked_mul(r),
                _ => return None,
            };
            // PHP turns an overflowing integer result into a float.
            Some(Type::single(
                result.map_or(Atomic::TFloat, Atomic::TLiteralInt),
            ))
        }
        // `Foo::BAR` / `self::BAR` referencing an enum case or a plain class
        // constant of an already-collected same-file class-like.
        php_ast::owned::ExprKind::ClassConstAccess(cca) => {
            let php_ast::owned::ExprKind::Name(class_name) = &cca.class.kind else {
                return None;
            };
            let php_ast::owned::ExprKind::Identifier(const_name) = &cca.member.kind else {
                return None;
            };
            let own = collector.own_constants.as_ref();
            let resolved = match (class_name.kind, class_name.as_str()) {
                (php_ast::ast::NameKind::Unqualified, only)
                    if only.eq_ignore_ascii_case("self") =>
                {
                    own?.fqcn.clone()
                }
                (php_ast::ast::NameKind::Unqualified, only)
                    if only.eq_ignore_ascii_case("parent") =>
                {
                    own?.parent.clone()?
                }
                _ => collector.resolve_ast_name(class_name),
            };
            if const_name.as_ref() == "class" {
                return Some(Type::single(Atomic::TClassString(Some(Name::from(
                    resolved.as_str(),
                )))));
            }
            if let Some(own) = own.filter(|own| own.fqcn.eq_ignore_ascii_case(&resolved)) {
                if own.cases.contains(const_name.as_ref()) {
                    return Some(Type::single(Atomic::TNamedObject {
                        fqcn: Name::from(own.fqcn.as_str()),
                        type_params: mir_types::union::empty_type_params(),
                    }));
                }
                return own.types.get(const_name.as_ref()).cloned();
            }
            if let Some(enum_def) = collector
                .slice
                .enums
                .iter()
                .find(|e| e.fqcn.eq_ignore_ascii_case(&resolved))
            {
                if enum_def.cases.contains_key(const_name.as_ref()) {
                    // Matches `find_class_constant_in_class`'s own enum-case
                    // representation (a plain `TNamedObject`, not
                    // `TLiteralEnumCase` — that atom is reserved for
                    // match-narrowing/contradiction checks) so this constant's
                    // inferred type subtypes the enum the same way a direct
                    // `Suit::Hearts` access already does.
                    return Some(Type::single(Atomic::TNamedObject {
                        fqcn: Name::from(enum_def.fqcn.as_ref()),
                        type_params: mir_types::union::empty_type_params(),
                    }));
                }
                if let Some(c) = enum_def.own_constants.get(const_name.as_ref()) {
                    return Some(c.ty.clone());
                }
                return None;
            }
            collector
                .slice
                .classes
                .iter()
                .find(|c| c.fqcn.eq_ignore_ascii_case(&resolved))
                .and_then(|c| c.own_constants.get(const_name.as_ref()))
                .map(|c| c.ty.clone())
        }
        _ => None,
    }
}

/// A handful of core constants whose real runtime value depends on the target
/// platform/SAPI — the bundled stub's `define()` only ever states one literal
/// (e.g. `PHP_OS = "Linux"`, `PHP_OS_FAMILY = "Linux"`, `DIRECTORY_SEPARATOR =
/// "/"`), which would otherwise narrow the constant to that single literal
/// and make every cross-platform/SAPI guard (`'\\' === DIRECTORY_SEPARATOR`)
/// look "impossible". Widen to the constant's own base scalar type instead,
/// except for `PHP_INT_SIZE`: PHP only supports 32- and 64-bit integer sizes,
/// so its precise finite domain is `4|8`.
fn widen_environment_dependent_constant(name: &str, inferred: Type) -> Type {
    match name {
        "PHP_OS" | "PHP_OS_FAMILY" | "PHP_SAPI" => Type::single(Atomic::TString),
        "DIRECTORY_SEPARATOR" => Type::single(Atomic::TNonEmptyString),
        "PHP_INT_SIZE" => Type::from_vec(vec![Atomic::TLiteralInt(4), Atomic::TLiteralInt(8)]),
        _ => inferred,
    }
}

/// A native scalar type hint on a class/interface/enum constant (PHP 8.3+)
/// otherwise wins over literal inference outright, discarding precision a
/// same-kind literal would give (`const int ID = 5;` typing as bare `int`
/// instead of `5`). Narrows back to the literal only when the hint is
/// exactly the literal's own base scalar — anything else (e.g. a `float`
/// hint on an int literal, which PHP coerces to a float value at runtime)
/// keeps the hint as-is.
pub(super) fn const_type_with_literal_narrowing(
    hint_ty: Option<Type>,
    literal_ty: Option<Type>,
) -> Option<Type> {
    let narrows = match (
        hint_ty.as_ref().map(|t| t.types.as_slice()),
        literal_ty.as_ref().map(|t| t.types.as_slice()),
    ) {
        (Some([Atomic::TInt]), Some([Atomic::TLiteralInt(_)]))
        | (Some([Atomic::TString]), Some([Atomic::TLiteralString(_)]))
        | (Some([Atomic::TString]), Some([Atomic::TNonEmptyString | Atomic::TNonFalsyString])) => {
            true
        }
        // A bare `array` hint (key/value both unannotated `mixed`) narrows to
        // the literal's own keyed-shape/list type the same way — an explicitly
        // narrower hint (`array<int, string>`) is left as-is, since the
        // literal might not actually satisfy it and this isn't the place to
        // check that.
        (Some([Atomic::TArray { key, value }]), Some([Atomic::TKeyedArray { .. }])) => {
            key.is_mixed() && value.is_mixed()
        }
        _ => false,
    };
    if narrows {
        literal_ty
    } else {
        hint_ty.or(literal_ty)
    }
}

// ---------------------------------------------------------------------------
// DefinitionCollector
// ---------------------------------------------------------------------------

struct NsBlockBuilder {
    start: u32,
    namespace: Option<Arc<str>>,
    imports: ImportMaps,
}

/// `use` aliases, one map per `UseKind`: alias → FQN.
#[derive(Default)]
struct ImportMaps {
    class: FxHashMap<String, String>,
    function: FxHashMap<String, String>,
    constant: FxHashMap<String, String>,
}

impl ImportMaps {
    fn insert(&mut self, kind: php_ast::ast::UseKind, alias: &str, full_name: &str) {
        use php_ast::ast::UseKind;
        let map = match kind {
            UseKind::Function => &mut self.function,
            UseKind::Const => &mut self.constant,
            _ => &mut self.class,
        };
        map.insert(alias.to_string(), full_name.to_string());
    }
}

type InternedImports = Arc<FxHashMap<mir_types::Name, mir_types::Name>>;

fn intern_imports(raw: FxHashMap<String, String>) -> InternedImports {
    Arc::new(
        raw.into_iter()
            .map(|(alias, fqcn)| (mir_types::Name::new(&alias), mir_types::Name::new(&fqcn)))
            .collect(),
    )
}

pub struct DefinitionCollector<'a> {
    slice: StubSlice,
    file: Arc<str>,
    source: &'a str,
    source_map: &'a php_rs_parser::source_map::SourceMap,
    namespace: Option<String>,
    /// `use` aliases: alias → FQCN. `UseKind::Normal` only — every consumer
    /// resolves a class/type/attribute/exception name, so a `use function`/
    /// `use const` alias must never appear here.
    use_aliases: FxHashMap<String, String>,
    issues: IssueBuffer,
    /// When `Some`, stub symbols annotated with `@since`/`@removed` are filtered
    /// against this target version. `None` disables filtering (user code).
    php_version: Option<PhpVersion>,
    /// The PHP version user code is analyzed for; `None` checks every version's rules.
    target_version: Option<PhpVersion>,
    /// The first namespace declaration seen in this file. Matches the semantics
    /// of `project.rs` which only records the first namespace per file.
    first_namespace: Option<String>,
    /// Every `use` import in this file across all namespace blocks; never
    /// cleared, so braced-namespace imports are not lost. Feeds the slice's
    /// `class_imports` / `function_imports` / `const_imports`.
    accumulated_imports: ImportMaps,
    /// One entry per `namespace` declaration, in source order.
    ns_blocks: Vec<NsBlockBuilder>,
    /// Static-property write targets found in this file, from
    /// `literal_types::scan_static_property_writes(program)` — the soundness
    /// gate for initializer-based property type refinement: a
    /// property written to anywhere in its own file must not be refined from
    /// its literal default.
    static_writes: literal_types::StaticWrites,
    /// Constants of the class-like being collected, for `self::X` in constant initializers.
    own_constants: Option<OwnConstants>,
    /// `class_alias(original, alias)` calls with literal names: lowercase alias → (original, alias, call site).
    class_aliases: FxHashMap<String, (Arc<str>, Arc<str>, Location)>,
    global_writes: global_writes::GlobalWrites,
    /// Nesting of the file-scope statement being visited; 0 for a top-level one.
    stmt_depth: u32,
}

pub(super) struct OwnConstants {
    fqcn: String,
    parent: Option<String>,
    cases: FxHashSet<String>,
    types: FxHashMap<String, Type>,
}

impl<'a> DefinitionCollector<'a> {
    fn virtual_hooks(&self, hooks: &[php_ast::owned::PropertyHook], name: &str) -> u8 {
        let backing = format!("$this->{name}");
        let uses_backing = hooks.iter().any(|h| {
            let body = self
                .source
                .get(h.span.start as usize..h.span.end as usize)
                .unwrap_or_default();
            body.match_indices(&backing).any(|(at, _)| {
                !body[at + backing.len()..]
                    .starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_' || !c.is_ascii())
            })
        });
        if uses_backing {
            return 0;
        }
        hooks
            .iter()
            .map(|h| hook_bit(h.kind))
            .fold(0, |acc, bit| acc | bit)
    }

    pub fn new_for_slice(
        file: Arc<str>,
        source: &'a str,
        source_map: &'a php_rs_parser::source_map::SourceMap,
    ) -> Self {
        let slice = StubSlice {
            file: Some(file.clone()),
            ..StubSlice::default()
        };
        Self {
            source_map,
            slice,
            file,
            source,
            namespace: None,
            use_aliases: FxHashMap::default(),
            issues: IssueBuffer::new(),
            php_version: None,
            target_version: None,
            first_namespace: None,
            accumulated_imports: ImportMaps::default(),
            ns_blocks: Vec::new(),
            static_writes: literal_types::StaticWrites::default(),
            global_writes: Default::default(),
            stmt_depth: 0,
            own_constants: None,
            class_aliases: FxHashMap::default(),
        }
    }

    /// Enable `@since`/`@removed` filtering against the given target PHP
    /// version. Used by the stub loader so that symbols introduced after, or
    /// removed at or before, the target version are not registered.
    pub fn with_php_version(mut self, version: PhpVersion) -> Self {
        self.php_version = Some(version);
        self.target_version = Some(version);
        self
    }

    /// Check version-dependent language rules against `version` without filtering symbols.
    pub fn with_target_version(mut self, version: PhpVersion) -> Self {
        self.target_version = Some(version);
        self
    }

    /// Whether the target version is below `version`; `true` when no target is set.
    fn targets_before(&self, version: PhpVersion) -> bool {
        self.target_version.is_none_or(|v| v < version)
    }

    /// Returns `true` if a docblock's `@since`/`@removed` tags allow this
    /// symbol to exist at the configured target version. When no target is
    /// configured (user code), always returns `true`.
    fn version_allows(&self, doc: &crate::parser::ParsedDocblock) -> bool {
        match self.php_version {
            Some(v) => v.includes_symbol(doc.since.as_deref(), doc.removed.as_deref()),
            None => true,
        }
    }

    /// Whether a stub element (function/method/param) carrying
    /// `#[PhpStormStubsElementAvailable]` is available at the configured target
    /// version. Always `true` for user code (`php_version == None`) or when the
    /// attribute is absent. See [`version_attrs`].
    fn version_attr_available(&self, attrs: &[php_ast::owned::Attribute]) -> bool {
        match self.php_version {
            Some(v) => version_attrs::is_available(attrs, &self.use_aliases, v),
            None => true,
        }
    }

    /// The `#[LanguageLevelTypeAware]` type-string override for the target
    /// version, if any. `None` for user code, an absent attribute, or an empty
    /// (`default: ''`) resolution. Callers parse the string via
    /// [`parse_type_string`](crate::parser::docblock::parse_type_string).
    fn version_attr_type_string(&self, attrs: &[php_ast::owned::Attribute]) -> Option<String> {
        let v = self.php_version?;
        version_attrs::type_aware(attrs, &self.use_aliases, v)
    }

    /// Whether an element (function/method) is marked `#[Pure]`. Mirrors the
    /// [`Self::deprecation`]/inline deprecated handling: matches
    /// on the last name segment so it works with both bare attrs and aliased
    /// imports, independent of stub vs source. Stub purity (phpstorm-stubs)
    /// flows from these attributes when a docblock tag is absent.
    fn pure_attr(&self, attrs: &[php_ast::owned::Attribute]) -> bool {
        attrs
            .iter()
            .any(|a| a.name.last_part().eq_ignore_ascii_case("Pure"))
    }

    fn parse_docblock_from_node(
        &self,
        doc_comment: Option<&php_ast::owned::Comment>,
    ) -> crate::parser::ParsedDocblock {
        doc_comment
            .map(|c| crate::parser::DocblockParser::parse(&c.text))
            .unwrap_or_default()
    }

    /// Tag descriptions are only kept for user code; bundled stubs are re-collected
    /// on every session and nothing reads their descriptions.
    fn parse_callable_docblock(
        &self,
        doc_comment: Option<&php_ast::owned::Comment>,
    ) -> crate::parser::ParsedDocblock {
        let capture = !crate::stubs::is_stub_path(&self.file);
        doc_comment
            .map(|c| {
                if capture {
                    crate::parser::DocblockParser::parse_with_descriptions(&c.text)
                } else {
                    crate::parser::DocblockParser::parse(&c.text)
                }
            })
            .unwrap_or_default()
    }

    /// Writes accumulated namespace and import data into `self.slice` so that
    /// `file_namespace()` and the `file_*_imports()` queries can derive them via
    /// `collect_file_definitions`. Called at the end of `collect_slice`.
    fn finalize_slice(&mut self) {
        self.slice.global_writes = std::mem::take(&mut self.global_writes).into_sorted();
        // A class declared under an alias's name is an IDE stub (`if (false) { class X {} }`):
        // at runtime the alias is the original class.
        for (alias_lower, (original, alias, location)) in std::mem::take(&mut self.class_aliases) {
            if original.eq_ignore_ascii_case(alias.as_ref()) {
                continue;
            }
            if let Some(class) = self
                .slice
                .classes
                .iter_mut()
                .find(|c| c.fqcn.eq_ignore_ascii_case(&alias_lower))
            {
                if class.parent.is_none() {
                    Arc::make_mut(class).parent = Some(original);
                }
                continue;
            }
            // A subclass resolves the alias's name and members.
            self.slice
                .classes
                .push(Arc::new(mir_codebase::definitions::ClassDef {
                    short_name: alias.rsplit('\\').next().unwrap_or(&alias).into(),
                    fqcn: alias,
                    parent: Some(original),
                    is_alias: true,
                    location: Some(location),
                    ..Default::default()
                }));
        }
        if self.ns_blocks.len() >= 2 {
            let builders = std::mem::take(&mut self.ns_blocks);
            let ends: Vec<u32> = builders
                .iter()
                .skip(1)
                .map(|b| b.start)
                .chain([u32::MAX])
                .collect();
            self.slice.namespace_blocks = builders
                .into_iter()
                .zip(ends)
                .map(|(b, end)| mir_codebase::NamespaceBlock {
                    start: b.start,
                    end,
                    namespace: b.namespace,
                    class_imports: intern_imports(b.imports.class),
                    function_imports: intern_imports(b.imports.function),
                    const_imports: intern_imports(b.imports.constant),
                })
                .collect();
        }
        if let Some(ns) = self.first_namespace.take() {
            self.slice.namespace = Some(Arc::from(ns.as_str()));
        }
        let imports = std::mem::take(&mut self.accumulated_imports);
        for (raw, slot) in [
            (imports.class, &mut self.slice.class_imports),
            (imports.function, &mut self.slice.function_imports),
            (imports.constant, &mut self.slice.const_imports),
        ] {
            if !raw.is_empty() {
                *slot = intern_imports(raw);
            }
        }
    }

    pub fn collect_slice(self, program: &Program) -> (StubSlice, Vec<Issue>) {
        crate::recursion::ensure_phase_stack(|| self.collect_slice_inner(program))
    }

    fn collect_slice_inner(mut self, program: &Program) -> (StubSlice, Vec<Issue>) {
        // Scan before the main pass — property refinement in
        // `collect_class` consults the result.
        self.static_writes = literal_types::scan_static_property_writes(program);
        let _ = self.visit_program(program);
        self.finalize_slice();
        (self.slice, self.issues.into_all_issues())
    }

    // -----------------------------------------------------------------------
    // FQCN resolution helpers
    // -----------------------------------------------------------------------
    // Type Resolution (delegating to resolution module)
    // -----------------------------------------------------------------------

    fn resolve_name(&self, name: &str) -> String {
        resolution::resolve_name(name, &self.namespace, &self.use_aliases)
    }

    fn has_override_attribute(&self, attributes: &[php_ast::owned::Attribute]) -> bool {
        self.has_attribute(attributes, "Override")
    }

    /// `#[\NoDiscard]`'s message (empty without one); `None` without the attribute.
    pub(crate) fn no_discard_attribute(
        &self,
        attributes: &[php_ast::owned::Attribute],
    ) -> Option<Arc<str>> {
        let attr = attributes.iter().find(|a| {
            self.resolve_ast_name(&a.name)
                .trim_start_matches('\\')
                .eq_ignore_ascii_case("NoDiscard")
        })?;
        let message = attr
            .args
            .iter()
            .find(|arg| {
                arg.name
                    .as_ref()
                    .is_none_or(|n| n.last_part().eq_ignore_ascii_case("message"))
            })
            .and_then(|arg| arg.value())
            .and_then(crate::expr::helpers::extract_string_from_expr);
        Some(Arc::from(message.unwrap_or_default()))
    }

    /// Whether one of `attributes` names the global class `name`.
    fn has_attribute(&self, attributes: &[php_ast::owned::Attribute], name: &str) -> bool {
        attributes.iter().any(|a| {
            self.resolve_ast_name(&a.name)
                .trim_start_matches('\\')
                .eq_ignore_ascii_case(name)
        })
    }

    /// The class an `instanceof` operand names; `None` for `static`, `parent` or a dynamic one.
    fn instanceof_class_name(
        &self,
        expr: &php_ast::owned::Expr,
        class_fqcn: Option<&str>,
    ) -> Option<String> {
        use php_ast::ast::NameKind;
        let php_ast::owned::ExprKind::Name(name) = &expr.kind else {
            return None;
        };
        match (name.kind, name.as_str()) {
            (NameKind::Error, _) => None,
            (NameKind::Unqualified, only) if only.eq_ignore_ascii_case("self") => {
                class_fqcn.map(str::to_string)
            }
            (NameKind::Unqualified, only)
                if only.eq_ignore_ascii_case("static") || only.eq_ignore_ascii_case("parent") =>
            {
                None
            }
            _ => Some(
                self.resolve_ast_name(name)
                    .trim_start_matches('\\')
                    .to_string(),
            ),
        }
    }

    fn resolve_ast_name(&self, name: &php_ast::owned::Name) -> String {
        use php_ast::ast::NameKind;
        match name.kind {
            NameKind::FullyQualified => name.join_parts(),
            NameKind::Relative => match &self.namespace {
                Some(ns) => format!("{ns}\\{}", name.as_str()),
                None => name.join_parts(),
            },
            _ => self.resolve_name(name.as_str()),
        }
    }

    /// Types own constants before members so `self::X` resolves in any order; returns the outer scope.
    fn enter_own_constants(
        &mut self,
        fqcn: &str,
        parent: Option<&str>,
        cases: FxHashSet<String>,
        consts: &[(&str, &php_ast::owned::Expr)],
    ) -> Option<OwnConstants> {
        let prev = self.own_constants.replace(OwnConstants {
            fqcn: fqcn.to_string(),
            parent: parent.map(str::to_string),
            cases,
            types: FxHashMap::default(),
        });
        let mut pending: Vec<(&str, &php_ast::owned::Expr)> = consts.to_vec();
        while !pending.is_empty() {
            let mut resolved = Vec::new();
            pending.retain(
                |&(name, value)| match infer_const_value(self, &value.kind) {
                    Some(ty) => {
                        resolved.push((name.to_string(), ty));
                        false
                    }
                    None => true,
                },
            );
            if resolved.is_empty() {
                break;
            }
            if let Some(own) = self.own_constants.as_mut() {
                own.types.extend(resolved);
            }
        }
        prev
    }

    /// The own constants with a single literal int or string type, in declaration order.
    fn own_literal_constants(
        &self,
        consts: &[(&str, &php_ast::owned::Expr)],
    ) -> Arc<Vec<(Arc<str>, Atomic)>> {
        let Some(own) = &self.own_constants else {
            return Arc::default();
        };
        Arc::new(
            consts
                .iter()
                .filter_map(|(name, _)| match own.types.get(*name)?.types.as_slice() {
                    [a @ (Atomic::TLiteralInt(_) | Atomic::TLiteralString(_))] => {
                        Some((Arc::from(*name), a.clone()))
                    }
                    _ => None,
                })
                .collect(),
        )
    }

    /// Compute the FQCN a class/interface/trait/enum *declaration* establishes
    /// for its own short name: `current_namespace \ short_name`, never run
    /// through `use`-alias substitution. A declaration names a new symbol, it
    /// doesn't reference an existing one — unlike `resolve_name`, which must
    /// consult `use_aliases` because callers pass it names being *referenced*
    /// (`extends`, `implements`, type hints, ...). Using `resolve_name` here
    /// misfires when the short name collides with a `use function`/`use
    /// const` alias of the same spelling (legal in PHP, since functions and
    /// constants live in a separate symbol table from classes): the
    /// declaration would be silently registered under the alias's target
    /// FQCN instead of its own namespace.
    fn declared_fqn(&self, short_name: &str) -> String {
        match &self.namespace {
            Some(ns) => format!("{ns}\\{short_name}"),
            None => short_name.to_string(),
        }
    }

    /// Every caller of this wrapper resolves a name that came from a
    /// docblock tag (`@template-implements`, `@mixin`, `@psalm-import-type`,
    /// `@require-extends`, …), so the builtin-name leniency is always on —
    /// native code references (type hints) go through `resolve_union`
    /// instead, which keeps that leniency off.
    fn resolve_type_name(&self, name: &str, full_qualify: bool) -> mir_types::Name {
        resolution::resolve_type_name(name, full_qualify, true, &self.namespace, &self.use_aliases)
    }

    fn fill_self_static_parent(union: Type, class_fqcn: &str) -> Type {
        resolution::fill_self_static_parent(union, class_fqcn)
    }

    fn resolve_union_doc(&self, union: Type) -> Type {
        resolution::resolve_union_doc(union, &self.namespace, &self.use_aliases)
    }

    fn resolve_union_doc_with_aliases(
        &self,
        union: Type,
        aliases: &FxHashMap<String, Type>,
    ) -> Type {
        resolution::resolve_union_doc_with_aliases(
            union,
            aliases,
            &self.namespace,
            &self.use_aliases,
        )
    }

    fn resolve_union_opt(&self, opt: Option<Type>) -> Option<Type> {
        resolution::resolve_union_opt(opt, &self.namespace, &self.use_aliases)
    }

    /// Like `resolve_union_doc_with_templates`, but also expands a bare class
    /// name matching a same-file `@psalm-type`/`@phpstan-type` alias before
    /// falling back to template/namespace resolution. Used for magic
    /// `@property`/`@method` docblock member types (`add_docblock_members`),
    /// so `@property Foo $x` in a namespaced file stores `App\Foo`, not the
    /// unqualified `Foo` that would fail every existence check and reference
    /// recording.
    fn resolve_docblock_member_type(
        &self,
        union: Type,
        aliases: &FxHashMap<String, Type>,
        template_names: &rustc_hash::FxHashSet<String>,
        template_params: &[TemplateParam],
        defining_entity: &str,
    ) -> Type {
        // Alias substitution first (recurses into nested positions — a
        // generic type argument, an array's key/value type, … — via
        // `expand_aliases_only`), THEN template/namespace resolution, same
        // ordering as the other docblock-type resolution call sites.
        let expanded = expand_aliases_only(union, aliases);
        self.resolve_union_doc_with_templates(
            expanded,
            template_names,
            defining_entity,
            template_params,
        )
    }

    fn resolve_union_doc_with_templates(
        &self,
        union: Type,
        template_names: &rustc_hash::FxHashSet<String>,
        defining_entity: &str,
        template_params: &[TemplateParam],
    ) -> Type {
        let mut result = Type::empty();
        result.possibly_undefined = union.possibly_undefined;
        result.from_docblock = union.from_docblock;
        for atomic in union.types {
            match &atomic {
                mir_types::Atomic::TNamedObject { fqcn, type_params }
                    if type_params.is_empty() && template_names.contains(fqcn.as_ref()) =>
                {
                    // Find the bound for this template parameter
                    let bound = template_params
                        .iter()
                        .find(|tp| tp.name.as_ref() == fqcn.as_ref())
                        .and_then(|tp| tp.bound.as_deref().cloned())
                        .unwrap_or_else(Type::mixed);

                    // This is a template parameter reference
                    result.add_type(mir_types::Atomic::TTemplateParam {
                        name: *fqcn,
                        as_type: Box::new(bound),
                        defining_entity: defining_entity.into(),
                    });
                }
                // A generic class like ObjectProphecy<T>: the outer class name must be
                // FQN-qualified (it is a real class, not a template), and type_params are
                // recursed through this function so template names inside (e.g. T) are
                // properly converted to TTemplateParam.
                // Guard: PHP built-in pseudo-types (array, iterable, callable, …) can appear
                // as TNamedObject with type params in some docblock parse paths; do not
                // namespace-qualify those — fall through to resolve_union_doc.
                mir_types::Atomic::TNamedObject { fqcn, type_params }
                    if !type_params.is_empty()
                        && (!is_php_builtin_type(fqcn.as_ref())
                            || resolution::is_self_static_parent_keyword(fqcn)
                            || crate::subtype::is_type_operator(fqcn.trim_start_matches('\\'))) =>
                {
                    let resolved_fqcn = if resolution::is_self_static_parent_keyword(fqcn) {
                        *fqcn
                    } else {
                        resolution::resolve_type_name(
                            fqcn.as_ref(),
                            true,
                            true,
                            &self.namespace,
                            &self.use_aliases,
                        )
                    };
                    let new_params: Vec<Type> = type_params
                        .iter()
                        .map(|p| {
                            self.resolve_union_doc_with_templates(
                                p.clone(),
                                template_names,
                                defining_entity,
                                template_params,
                            )
                        })
                        .collect();
                    result.add_type(mir_types::Atomic::TNamedObject {
                        fqcn: resolved_fqcn,
                        type_params: mir_types::union::vec_to_type_params(new_params),
                    });
                }
                // Bare non-template class name (empty type_params, not a template param):
                // FQN-qualify it so same-namespace class references in docblocks are stored
                // with their full path. PHP built-in type keywords (array, list, callable, …)
                // are excluded — they must not be namespace-qualified even if the docblock
                // parser emits them as TNamedObject.
                mir_types::Atomic::TNamedObject { fqcn, .. }
                    if !is_php_builtin_type(fqcn.as_ref()) =>
                {
                    let resolved_fqcn = resolution::resolve_type_name(
                        fqcn.as_ref(),
                        true,
                        true,
                        &self.namespace,
                        &self.use_aliases,
                    );
                    result.add_type(mir_types::Atomic::TNamedObject {
                        fqcn: resolved_fqcn,
                        type_params: mir_types::union::empty_type_params(),
                    });
                }
                // Intersection bound like `Type&Named`: recurse into each part so every
                // class name inside is FQN-qualified and template references are converted.
                mir_types::Atomic::TIntersection { parts } => {
                    let new_parts: Vec<Type> = parts
                        .iter()
                        .map(|p| {
                            self.resolve_union_doc_with_templates(
                                p.clone(),
                                template_names,
                                defining_entity,
                                template_params,
                            )
                        })
                        .collect();
                    result.add_type(mir_types::Atomic::TIntersection {
                        parts: mir_types::union::vec_to_type_params(new_parts),
                    });
                }
                // Array types: recurse into key and value with template awareness so that
                // bare template names like `L` inside `array<int, L>` are converted to
                // TTemplateParam rather than left as unresolved TNamedObject references.
                mir_types::Atomic::TArray { key, value } => {
                    result.add_type(mir_types::Atomic::TArray {
                        key: Box::new(self.resolve_union_doc_with_templates(
                            *key.clone(),
                            template_names,
                            defining_entity,
                            template_params,
                        )),
                        value: Box::new(self.resolve_union_doc_with_templates(
                            *value.clone(),
                            template_names,
                            defining_entity,
                            template_params,
                        )),
                    });
                }
                mir_types::Atomic::TNonEmptyArray { key, value } => {
                    result.add_type(mir_types::Atomic::TNonEmptyArray {
                        key: Box::new(self.resolve_union_doc_with_templates(
                            *key.clone(),
                            template_names,
                            defining_entity,
                            template_params,
                        )),
                        value: Box::new(self.resolve_union_doc_with_templates(
                            *value.clone(),
                            template_names,
                            defining_entity,
                            template_params,
                        )),
                    });
                }
                mir_types::Atomic::TList { value } => {
                    result.add_type(mir_types::Atomic::TList {
                        value: Box::new(self.resolve_union_doc_with_templates(
                            *value.clone(),
                            template_names,
                            defining_entity,
                            template_params,
                        )),
                    });
                }
                mir_types::Atomic::TNonEmptyList { value } => {
                    result.add_type(mir_types::Atomic::TNonEmptyList {
                        value: Box::new(self.resolve_union_doc_with_templates(
                            *value.clone(),
                            template_names,
                            defining_entity,
                            template_params,
                        )),
                    });
                }
                mir_types::Atomic::TKeyedArray {
                    properties,
                    is_open,
                    is_list,
                } => {
                    let new_props = properties.map_types(|ty| {
                        self.resolve_union_doc_with_templates(
                            ty.clone(),
                            template_names,
                            defining_entity,
                            template_params,
                        )
                    });
                    result.add_type(mir_types::Atomic::TKeyedArray {
                        properties: std::sync::Arc::new(new_props),
                        is_open: *is_open,
                        is_list: *is_list,
                    });
                }
                mir_types::Atomic::TObjectShape { properties } => {
                    let new_props = properties.map_types(|ty| {
                        self.resolve_union_doc_with_templates(
                            ty.clone(),
                            template_names,
                            defining_entity,
                            template_params,
                        )
                    });
                    result.add_type(mir_types::Atomic::TObjectShape {
                        properties: std::sync::Arc::new(new_props),
                    });
                }
                // Conditional return type: recurse into subject and both branches with the
                // same template context so class names and template references inside them
                // are resolved correctly.
                mir_types::Atomic::TConditional { data } => {
                    result.add_type(mir_types::Atomic::TConditional {
                        data: Box::new(mir_types::atomic::ConditionalData {
                            param_name: data.param_name,
                            subject: self.resolve_union_doc_with_templates(
                                data.subject.clone(),
                                template_names,
                                defining_entity,
                                template_params,
                            ),
                            if_true: self.resolve_union_doc_with_templates(
                                data.if_true.clone(),
                                template_names,
                                defining_entity,
                                template_params,
                            ),
                            if_false: self.resolve_union_doc_with_templates(
                                data.if_false.clone(),
                                template_names,
                                defining_entity,
                                template_params,
                            ),
                        }),
                    });
                }
                // Closure/callable param & return types: recurse with template awareness so
                // a bare template name used inside `Closure(T): R` (e.g. a higher-order
                // function's predicate/mapper param) is converted to TTemplateParam instead
                // of falling through to resolve_union_doc, which has no template context and
                // would leave it as an unresolved bare class-like reference to "T".
                mir_types::Atomic::TClosure { data } => {
                    let new_params = data
                        .params
                        .iter()
                        .map(|p| {
                            let mut p = p.clone();
                            p.ty = p.ty.as_ref().map(|t| {
                                mir_types::compact::SimpleType::from_union(
                                    self.resolve_union_doc_with_templates(
                                        t.to_union(),
                                        template_names,
                                        defining_entity,
                                        template_params,
                                    ),
                                )
                            });
                            p
                        })
                        .collect();
                    result.add_type(mir_types::Atomic::TClosure {
                        data: Box::new(mir_types::atomic::ClosureData {
                            params: new_params,
                            return_type: self.resolve_union_doc_with_templates(
                                data.return_type.clone(),
                                template_names,
                                defining_entity,
                                template_params,
                            ),
                            this_type: data.this_type.clone(),
                            is_pure: data.is_pure,
                            is_static: data.is_static,
                            rejects_surplus_args: data.rejects_surplus_args,
                            is_impure: data.is_impure,
                        }),
                    });
                }
                mir_types::Atomic::TCallable {
                    params,
                    return_type,
                    is_pure,
                } => {
                    let new_params = params.as_ref().map(|ps| {
                        ps.iter()
                            .map(|p| {
                                let mut p = p.clone();
                                p.ty = p.ty.as_ref().map(|t| {
                                    mir_types::compact::SimpleType::from_union(
                                        self.resolve_union_doc_with_templates(
                                            t.to_union(),
                                            template_names,
                                            defining_entity,
                                            template_params,
                                        ),
                                    )
                                });
                                p
                            })
                            .collect::<Vec<_>>()
                            .into()
                    });
                    let new_return_type = return_type.as_deref().map(|t| {
                        Box::new(self.resolve_union_doc_with_templates(
                            t.clone(),
                            template_names,
                            defining_entity,
                            template_params,
                        ))
                    });
                    result.add_type(mir_types::Atomic::TCallable {
                        params: new_params,
                        return_type: new_return_type,
                        is_pure: *is_pure,
                    });
                }
                mir_types::Atomic::TKeyOf { target } => {
                    result.add_type(mir_types::Atomic::TKeyOf {
                        target: Box::new(self.resolve_union_doc_with_templates(
                            *target.clone(),
                            template_names,
                            defining_entity,
                            template_params,
                        )),
                    });
                }
                mir_types::Atomic::TValueOf { target } => {
                    result.add_type(mir_types::Atomic::TValueOf {
                        target: Box::new(self.resolve_union_doc_with_templates(
                            *target.clone(),
                            template_names,
                            defining_entity,
                            template_params,
                        )),
                    });
                }
                // `class-string<T>`/`interface-string<T>` where `T` matches a
                // template param: leave the inner name as the bare template
                // name, same shielding `TNamedObject` gets above — some
                // downstream `class-string<TemplateParam>` consumers match on
                // this literal bare name against the current template
                // context, not a qualified FQCN.
                mir_types::Atomic::TClassString(Some(name))
                    if template_names.contains(name.as_ref()) =>
                {
                    result.add_type(atomic.clone());
                }
                mir_types::Atomic::TInterfaceString(Some(name))
                    if template_names.contains(name.as_ref()) =>
                {
                    result.add_type(atomic.clone());
                }
                _ => {
                    let resolved_union = self.resolve_union_doc(Type::single(atomic.clone()));
                    for resolved_atomic in resolved_union.types {
                        result.add_type(resolved_atomic);
                    }
                }
            }
        }
        result
    }

    fn build_assertions(
        &self,
        doc: &crate::parser::ParsedDocblock,
        type_aliases: Option<&FxHashMap<String, Type>>,
        template_names: &rustc_hash::FxHashSet<String>,
        template_params: &[TemplateParam],
        defining_entity: &str,
    ) -> Vec<Assertion> {
        // Expand local type aliases before resolving, matching every other
        // type position (@param/@return/template bounds).
        annotation::build_assertions(doc, |u| {
            let expanded = match type_aliases {
                Some(a) => expand_aliases_only(u, a),
                None => u,
            };
            if template_names.is_empty() {
                self.resolve_union_doc(expanded)
            } else {
                self.resolve_union_doc_with_templates(
                    expanded,
                    template_names,
                    defining_entity,
                    template_params,
                )
            }
        })
    }

    /// `@throws` class names resolved against the namespace; a local type alias
    /// naming class types expands to those classes.
    fn resolve_throws(
        &self,
        throws: &[String],
        aliases: Option<&FxHashMap<String, Type>>,
    ) -> Vec<Arc<str>> {
        let mut out = Vec::new();
        // Pseudo-types (`@throws void`) must be dropped before namespace-qualifying,
        // or they'd be stored as bogus `{namespace}\void` classes.
        for t in throws
            .iter()
            .filter(|t| !crate::diagnostics::is_docblock_keyword(t))
        {
            let alias_classes: Option<Vec<Arc<str>>> = aliases
                .and_then(|a| a.get(t.as_str()))
                .filter(|ty| import_placeholder_parts(ty).is_none())
                .and_then(|ty| {
                    ty.types
                        .iter()
                        .map(|a| match a {
                            mir_types::Atomic::TNamedObject { fqcn, .. } => {
                                Some(Arc::from(fqcn.trim_start_matches('\\')))
                            }
                            _ => None,
                        })
                        .collect()
                });
            match alias_classes {
                Some(classes) => out.extend(classes),
                None => out.push(Arc::from(self.resolve_name(t).as_str())),
            }
        }
        out
    }

    /// Source location of a docblock tag; `None` when the docblock's position is unknown.
    fn tag_location(&self, doc_start: Option<u32>, tag_span: (u32, u32)) -> Option<Location> {
        let base = doc_start?;
        Some(self.location(base + tag_span.0, base + tag_span.1))
    }

    fn tag_descriptions(
        &self,
        doc: &crate::parser::ParsedDocblock,
    ) -> Option<Arc<mir_codebase::TagDescriptions>> {
        if doc.param_descriptions.is_empty()
            && doc.return_description.is_none()
            && doc.throws_descriptions.is_empty()
        {
            return None;
        }
        Some(Arc::new(mir_codebase::TagDescriptions {
            params: doc
                .param_descriptions
                .iter()
                .map(|(name, desc)| (Arc::from(name.as_str()), Arc::from(desc.as_str())))
                .collect(),
            returns: doc.return_description.as_deref().map(Arc::from),
            throws: doc
                .throws_descriptions
                .iter()
                .filter(|(class, _)| !crate::diagnostics::is_docblock_keyword(class))
                .map(|(class, desc)| {
                    let fqcn = resolution::resolve_name(class, &self.namespace, &self.use_aliases);
                    (Arc::from(fqcn.as_str()), Arc::from(desc.as_str()))
                })
                .collect(),
        }))
    }

    fn location(&self, start: u32, end: u32) -> Location {
        let src = self.source;
        let start = crate::parser::skip_leading_attributes(src, start);
        let start_off = start as usize;
        let line_start = src[..start_off].rfind('\n').map(|p| p + 1).unwrap_or(0);
        let line = self.source_map.offset_to_line_col(start).line + 1;
        let col_start = src[line_start..start_off].chars().count() as u16;

        let end_off = (end as usize).min(src.len());
        let end_line_start = src[..end_off].rfind('\n').map(|p| p + 1).unwrap_or(0);
        let line_end = self.source_map.offset_to_line_col(end_off as u32).line + 1;
        let col_end = src[end_line_start..end_off].chars().count() as u16;

        Location::new(self.file.clone(), line, line_end, col_start, col_end)
    }

    // -----------------------------------------------------------------------
    // Docblock issue emission
    // -----------------------------------------------------------------------

    fn emit_docblock_issues(&mut self, doc: &crate::parser::ParsedDocblock, span_start: u32) {
        annotation::emit_docblock_issues(
            doc,
            span_start,
            self.php_version,
            self.file.clone(),
            self.source_map,
            &mut self.issues,
        );
    }

    /// `@deprecated` or `#[Deprecated]`, whatever version a stub gives in `since:`.
    fn deprecation(
        &self,
        doc_tag: Option<&str>,
        attributes: &[php_ast::owned::Attribute],
    ) -> Option<Arc<str>> {
        let attr = attributes
            .iter()
            .find(|a| a.name.last_part().eq_ignore_ascii_case("Deprecated"));
        doc_tag
            .map(Arc::from)
            .or_else(|| attr.map(|_| Arc::from("")))
    }

    // -----------------------------------------------------------------------
    // Visibility conversion
    // -----------------------------------------------------------------------

    fn convert_visibility(v: Option<AstVisibility>) -> Visibility {
        match v {
            Some(AstVisibility::Public) | None => Visibility::Public,
            Some(AstVisibility::Protected) => Visibility::Protected,
            Some(AstVisibility::Private) => Visibility::Private,
            _ => Visibility::Public,
        }
    }

    fn convert_set_visibility(modifiers: &php_ast::Modifiers) -> Option<Visibility> {
        modifiers
            .set_visibility
            .map(|v| Self::convert_visibility(Some(v)))
    }

    fn build_type_aliases(&self, doc: &crate::parser::ParsedDocblock) -> FxHashMap<String, Type> {
        self.build_type_aliases_inner(doc, false)
    }

    /// Like `build_type_aliases`, but an import from a class-like declared
    /// outside this slice binds to an [`import_placeholder`] that the db layer
    /// swaps for the source alias's body once that file is known.
    fn build_type_aliases_deferring_imports(
        &self,
        doc: &crate::parser::ParsedDocblock,
    ) -> FxHashMap<String, Type> {
        self.build_type_aliases_inner(doc, true)
    }

    fn build_type_aliases_inner(
        &self,
        doc: &crate::parser::ParsedDocblock,
        defer_cross_file: bool,
    ) -> FxHashMap<String, Type> {
        let mut aliases = FxHashMap::default();
        for alias in &doc.type_aliases {
            if alias.name.is_empty() || alias.type_expr.is_empty() {
                continue;
            }
            let mut ty = crate::parser::docblock::parse_type_string(&alias.type_expr);
            ty.from_docblock = true;
            aliases.insert(alias.name.clone(), self.resolve_union_doc(ty));
        }

        // Resolve same-file @psalm-import-type declarations. Cross-file imports
        // stay in `pending_import_types` and are resolved after all slices are
        // injected.
        for import in &doc.import_types {
            if import.from_class.is_empty() {
                continue;
            }
            let from_resolved = self.resolve_type_name(import.from_class.as_str(), true);
            // A `@psalm-import-type` source can be any class-like kind, not
            // just a class — interfaces/traits/enums can declare their own
            // `@psalm-type`/`@phpstan-type` aliases too.
            let resolved = self
                .slice
                .classes
                .iter()
                .find(|cls| cls.fqcn.as_ref() == from_resolved.as_ref())
                .and_then(|cls| cls.type_aliases.get(import.original.as_str()).cloned())
                .or_else(|| {
                    self.slice
                        .interfaces
                        .iter()
                        .find(|i| i.fqcn.as_ref() == from_resolved.as_ref())
                        .and_then(|i| i.type_aliases.get(import.original.as_str()).cloned())
                })
                .or_else(|| {
                    self.slice
                        .traits
                        .iter()
                        .find(|t| t.fqcn.as_ref() == from_resolved.as_ref())
                        .and_then(|t| t.type_aliases.get(import.original.as_str()).cloned())
                })
                .or_else(|| {
                    self.slice
                        .enums
                        .iter()
                        .find(|e| e.fqcn.as_ref() == from_resolved.as_ref())
                        .and_then(|e| e.type_aliases.get(import.original.as_str()).cloned())
                });
            if let Some(ty) = resolved {
                aliases.insert(import.local.clone(), ty);
            } else if defer_cross_file && !self.slice_declares(from_resolved.as_ref()) {
                aliases.insert(
                    import.local.clone(),
                    import_placeholder(from_resolved.as_ref(), &import.original),
                );
            }
        }

        self.expand_type_aliases_fixpoint(&mut aliases);
        // Bodies are already resolved; marking keeps the post-expansion
        // resolution pass from re-prefixing the consumer's namespace.
        for ty in aliases.values_mut() {
            *ty = resolution::mark_resolved(ty.clone(), &self.namespace, &self.use_aliases);
        }
        aliases
    }

    /// Alias map as stored on definitions, without resolution marks.
    fn stored_type_aliases(aliases: &FxHashMap<String, Type>) -> FxHashMap<Arc<str>, Type> {
        aliases
            .iter()
            .map(|(k, v)| {
                (
                    Arc::from(k.as_str()),
                    resolution::unmark_resolved(v.clone()),
                )
            })
            .collect()
    }

    fn slice_declares(&self, fqcn: &str) -> bool {
        let slice = &self.slice;
        slice.classes.iter().any(|c| c.fqcn.as_ref() == fqcn)
            || slice.interfaces.iter().any(|c| c.fqcn.as_ref() == fqcn)
            || slice.traits.iter().any(|c| c.fqcn.as_ref() == fqcn)
            || slice.enums.iter().any(|c| c.fqcn.as_ref() == fqcn)
    }

    /// An alias body can itself reference another alias in the same map
    /// (`@psalm-type A = B`, `@psalm-type B = int`); `resolve_union_doc`
    /// above has no knowledge of `aliases` and leaves such a reference as a
    /// bare `TNamedObject`, so without this pass `A` would resolve to `B`
    /// instead of fully expanding to `int`. Re-expanding every alias against
    /// the full map, bounded by the alias count, converges a finite chain of
    /// any depth in one pass per link and turns a cyclic definition
    /// (`A = B`, `B = A`) into a stable self-reference instead of looping
    /// forever.
    fn expand_type_aliases_fixpoint(&self, aliases: &mut FxHashMap<String, Type>) {
        for _ in 0..aliases.len() {
            let snapshot = self.with_qualified_alias_keys(aliases);
            for ty in aliases.values_mut() {
                *ty = expand_aliases_only(ty.clone(), &snapshot);
            }
        }
        // A genuinely self- or mutually-referential alias (`Tree = array{value:
        // int, children: array<Tree>}`) can never fully expand — the loop above
        // only guarantees an ACYCLIC chain of N aliases is fully resolved within
        // N passes. Any bare alias-name atom still present after that many
        // passes is, by construction, part of a real cycle — there's no other
        // way it could have survived — so it can never resolve to a real class.
        // Left as-is, it would become a phantom reference to a nonexistent
        // class two-plus levels into the expansion. Substitute `mixed` for
        // every alias name at this point instead: any part of a body that
        // was NOT part of a cycle contains no atom
        // matching an alias name at all (it was already fully expanded away
        // above), so this only ever touches genuinely-cyclic residue.
        let neutralize_cycles: FxHashMap<String, Type> = self
            .with_qualified_alias_keys(aliases)
            .into_keys()
            .map(|name| (name, Type::mixed()))
            .collect();
        for ty in aliases.values_mut() {
            *ty = expand_aliases_only(ty.clone(), &neutralize_cycles);
        }
    }

    /// Alias bodies are namespace-resolved before expansion, so a reference to
    /// alias `Value` appears as `Ns\Value`; key each alias by that name too.
    fn with_qualified_alias_keys(
        &self,
        aliases: &FxHashMap<String, Type>,
    ) -> FxHashMap<String, Type> {
        let mut keyed = aliases.clone();
        for (name, ty) in aliases {
            let qualified = self.resolve_type_name(name, true);
            keyed
                .entry(qualified.as_ref().to_string())
                .or_insert_with(|| ty.clone());
        }
        keyed
    }

    #[allow(clippy::too_many_arguments)]
    fn add_docblock_members(
        &self,
        doc: &crate::parser::ParsedDocblock,
        aliases: &FxHashMap<String, Type>,
        class_fqcn: &str,
        own_methods: &mut mir_codebase::definitions::MemberMap<Arc<MethodDef>>,
        own_properties: &mut mir_codebase::definitions::MemberMap<PropertyDef>,
        location: Option<Location>,
        doc_start: Option<u32>,
        template_names: &rustc_hash::FxHashSet<String>,
        template_params: &[TemplateParam],
    ) {
        for prop in &doc.properties {
            if prop.name.is_empty() || own_properties.contains_key(prop.name.as_str()) {
                continue;
            }
            let ty = if prop.type_hint.is_empty() {
                None
            } else {
                let mut parsed = crate::parser::docblock::parse_type_string(&prop.type_hint);
                parsed.from_docblock = true;
                Some(self.resolve_docblock_member_type(
                    parsed,
                    aliases,
                    template_names,
                    template_params,
                    class_fqcn,
                ))
            };
            own_properties.insert(
                Arc::from(prop.name.as_str()),
                PropertyDef {
                    name: Arc::from(prop.name.as_str()),
                    ty: mir_codebase::definitions::wrap_property_type(ty),
                    native_ty: None,
                    inferred_ty: None,
                    visibility: Visibility::Public,
                    set_visibility: None,
                    is_static: false,
                    is_readonly: prop.read_only,
                    default: None,
                    location: self
                        .tag_location(doc_start, prop.tag_span)
                        .or_else(|| location.clone()),
                    deprecated: None,
                    has_native_readonly: false,
                    is_override: false,
                    // Magic `@property` declarations carry no PHP native type.
                    has_native_type: false,
                    from_docblock: true,
                    get_only_hook: false,
                    abstract_hooks: 0,
                    virtual_hooks: 0,
                    write_only: false,
                },
            );
        }

        for method in &doc.methods {
            if method.name.is_empty() {
                continue;
            }
            let key = Arc::from(crate::util::php_ident_lowercase(&method.name));
            if own_methods.contains_key(&key) {
                continue;
            }
            let return_type_opt = if method.return_type.is_empty() {
                None
            } else {
                let mut parsed = crate::parser::docblock::parse_type_string(&method.return_type);
                parsed.from_docblock = true;
                Some(Self::fill_self_static_parent(
                    self.resolve_docblock_member_type(
                        parsed,
                        aliases,
                        template_names,
                        template_params,
                        class_fqcn,
                    ),
                    class_fqcn,
                ))
            };
            let params = method
                .params
                .iter()
                .map(|p| {
                    let ty = if p.type_hint.is_empty() {
                        None
                    } else {
                        let mut parsed = crate::parser::docblock::parse_type_string(&p.type_hint);
                        parsed.from_docblock = true;
                        Some(self.resolve_docblock_member_type(
                            parsed,
                            aliases,
                            template_names,
                            template_params,
                            class_fqcn,
                        ))
                    };
                    DeclaredParam {
                        closure_this: None,
                        name: Name::new(p.name.as_str()),
                        ty: mir_codebase::wrap_param_type(ty),
                        out_ty: None,
                        doc_type_raw: None,
                        doc_type_file: None,
                        has_default: p.is_optional,
                        default_text: None,
                        is_variadic: p.is_variadic,
                        is_byref: p.is_byref,
                        is_optional: p.is_optional,
                    }
                })
                .collect();
            own_methods.insert(
                key,
                Arc::new(MethodDef {
                    name: Arc::from(method.name.as_str()),
                    fqcn: Arc::from(class_fqcn),
                    params,
                    return_type: wrap_return_type(return_type_opt),
                    inferred_return_type: None,
                    native_return: None,
                    visibility: Visibility::Public,
                    is_static: method.is_static,
                    is_abstract: false,
                    is_final: false,
                    is_constructor: false,
                    template_params: vec![],
                    assertions: vec![],
                    throws: vec![],
                    throws_void: false,
                    immediately_invoked_params: vec![],
                    deprecated: None,
                    is_internal: false,
                    internal_scope: None,
                    is_pure: false,
                    is_impure: false,
                    no_named_arguments: false,
                    is_override: false,
                    no_discard: None,
                    location: self
                        .tag_location(doc_start, method.tag_span)
                        .or_else(|| location.clone()),
                    docstring: None,
                    tag_descriptions: None,
                    is_virtual: true,
                    globals: Default::default(),
                    taint_sink_params: vec![],
                    is_taint_source: false,
                    taint: None,
                    if_this_is: None,
                    self_out: None,
                    is_inherit_doc: false,
                    returns_by_ref: false,
                    is_mutation_free: false,
                    is_external_mutation_free: false,
                    inferred_mutation_free: false,
                    inferred_this_writes: None,
                    data_provider_targets: vec![],
                }),
            );
        }
    }

    // -----------------------------------------------------------------------
    // Process statements
    // -----------------------------------------------------------------------

    fn process_stmts(&mut self, stmts: &[php_ast::owned::Stmt]) -> ControlFlow<()> {
        for stmt in stmts.iter() {
            self.visit_stmt(stmt)?;
        }
        ControlFlow::Continue(())
    }

    // -----------------------------------------------------------------------
    // Global variable registry
    // -----------------------------------------------------------------------

    /// Scan a single statement: if it is `global $x` with a preceding
    /// `/** @var Type $x */` docblock, register the type in the codebase.
    fn try_collect_global_var_annotation(&mut self, stmt: &php_ast::owned::Stmt) {
        let php_ast::owned::StmtKind::Global(vars) = &stmt.kind else {
            return;
        };
        let Some(doc_comment) = stmt.leading_doc_comment() else {
            return;
        };
        let parsed = crate::parser::DocblockParser::parse(&doc_comment.text);
        self.emit_docblock_issues(&parsed, stmt.span.start);
        let Some(var_type) = parsed.var_type else {
            return;
        };
        let resolved_ty = self.resolve_union_doc(var_type);

        for var in vars.iter() {
            if let php_ast::owned::ExprKind::Variable(raw_name) = &var.kind {
                let name = raw_name.trim_start_matches('$');
                // If @var specifies a variable name, only register when it matches.
                if let Some(ref ann_name) = parsed.var_name {
                    if ann_name != name {
                        continue;
                    }
                }
                self.slice
                    .global_vars
                    .push((Arc::from(name), resolved_ty.clone()));
            }
        }
    }

    /// The global variable types a function's `@global Type $name` tags declare, also registered
    /// for `global` statements in functions that declare none.
    fn collect_doc_globals(
        &mut self,
        doc: &crate::parser::ParsedDocblock,
    ) -> Box<[(Arc<str>, Type)]> {
        let globals: Box<[(Arc<str>, Type)]> = doc
            .globals
            .iter()
            .map(|(name, ty)| (Arc::from(name.as_str()), self.resolve_union_doc(ty.clone())))
            .collect();
        self.slice.global_vars.extend(globals.iter().cloned());
        globals
    }

    /// Scan a list of statements and register any `@var`-annotated `global`
    /// declarations. Used for function bodies where the visitor does not recurse.
    fn scan_stmts_for_global_vars(&mut self, stmts: &[php_ast::owned::Stmt]) {
        for stmt in stmts.iter() {
            self.try_collect_global_var_annotation(stmt);
        }
    }

    /// Registers a `define('NAME', value)` call as a global constant. mir does
    /// no call-graph reachability analysis, so — like the guarded
    /// `function_exists()`-wrapped declarations above — a `define()` found
    /// anywhere is treated as unconditionally available, not gated on whether
    /// its enclosing function is ever actually called.
    fn try_collect_class_alias(&mut self, expr: &php_ast::owned::Expr) {
        use php_ast::owned::ExprKind;
        let ExprKind::FunctionCall(call) = &expr.kind else {
            return;
        };
        if !call
            .name
            .kind
            .name_bare()
            .is_some_and(|n| n.eq_ignore_ascii_case("class_alias"))
        {
            return;
        }
        let literal_class = |arg: Option<&php_ast::owned::Arg>| -> Option<String> {
            match &arg?.value()?.kind {
                ExprKind::String(s) => {
                    Some(crate::util::runtime_class_name(s.as_str()).to_string())
                }
                ExprKind::ClassConstAccess(cca) if matches!(&cca.member.kind, ExprKind::Identifier(id) if id.eq_ignore_ascii_case("class")) => {
                    match &cca.class.kind {
                        ExprKind::Name(name) => Some(
                            self.resolve_ast_name(name)
                                .trim_start_matches('\\')
                                .to_string(),
                        ),
                        _ => None,
                    }
                }
                _ => None,
            }
        };
        let (Some(original), Some(alias)) = (
            literal_class(call.args.first()),
            literal_class(call.args.get(1)),
        ) else {
            return;
        };
        let location = self.location(expr.span.start, expr.span.end);
        self.class_aliases.insert(
            alias.to_ascii_lowercase(),
            (
                Arc::from(original.as_str()),
                Arc::from(alias.as_str()),
                location,
            ),
        );
    }

    fn try_collect_define(&mut self, stmt: &php_ast::owned::Stmt, expr: &php_ast::owned::Expr) {
        let php_ast::owned::ExprKind::FunctionCall(call) = &expr.kind else {
            return;
        };
        let Some(fn_name) = call.name.kind.name_bare() else {
            return;
        };
        if !fn_name.eq_ignore_ascii_case("define") {
            return;
        }
        let Some(name_arg) = call.args.first() else {
            return;
        };
        let Some(name_value) = name_arg.value() else {
            return;
        };
        let Some(name) = self.define_name(name_value) else {
            return;
        };
        let define_doc = stmt
            .leading_doc_comment()
            .map(|c| crate::parser::DocblockParser::parse(&c.text))
            .unwrap_or_default();
        self.emit_docblock_issues(&define_doc, stmt.span.start);
        if !self.version_allows(&define_doc) {
            return;
        }
        let fqn: Arc<str> = Arc::from(name.as_str());
        // Try to infer the type of the constant value from the second argument
        let const_type = call
            .args
            .get(1)
            .and_then(|arg| arg.value())
            .and_then(|value| infer_const_value(self, &value.kind))
            .unwrap_or(Type::mixed());
        let const_type = widen_environment_dependent_constant(&fqn, const_type);
        self.slice.constants.push((fqn, const_type));
    }

    /// A `define()` name: `'NAME'` or `__NAMESPACE__ . '\\NAME'`.
    fn define_name(&self, expr: &php_ast::owned::Expr) -> Option<String> {
        use php_ast::ast::{BinaryOp, MagicConstKind};
        use php_ast::owned::ExprKind;
        match &expr.kind {
            ExprKind::String(name) => Some(name.as_str().to_string()),
            ExprKind::Binary(b) if b.op == BinaryOp::Concat => {
                let ExprKind::MagicConst(MagicConstKind::Namespace) = &b.left.kind else {
                    return None;
                };
                let ExprKind::String(rest) = &b.right.kind else {
                    return None;
                };
                let name = format!(
                    "{}{}",
                    self.namespace.as_deref().unwrap_or(""),
                    rest.as_str()
                );
                Some(name.trim_start_matches('\\').to_string())
            }
            _ => None,
        }
    }

    /// Recurses through control-flow wrappers to find `define()` calls inside
    /// a function/method body, which the top-level visitor never re-enters
    /// (see `visit_expr` below). Mirrors `stmts_use_func_get_args`'s
    /// recursion shape but deliberately does NOT descend into nested
    /// function/class declarations — those aren't collected by this pass
    /// either, so scanning inside them would be inconsistent scope creep.
    fn scan_stmts_for_defines(&mut self, stmts: &[php_ast::owned::Stmt]) {
        for stmt in stmts.iter() {
            self.scan_stmt_for_defines(stmt);
        }
    }

    fn scan_stmt_for_defines(&mut self, stmt: &php_ast::owned::Stmt) {
        match &stmt.kind {
            StmtKind::Expression(expr) => self.try_collect_define(stmt, expr),
            StmtKind::If(s) => {
                self.scan_stmt_for_defines(&s.then_branch);
                for branch in s.elseif_branches.iter() {
                    self.scan_stmt_for_defines(&branch.body);
                }
                if let Some(else_branch) = &s.else_branch {
                    self.scan_stmt_for_defines(else_branch);
                }
            }
            StmtKind::While(s) => self.scan_stmt_for_defines(&s.body),
            StmtKind::DoWhile(s) => self.scan_stmt_for_defines(&s.body),
            StmtKind::For(s) => self.scan_stmt_for_defines(&s.body),
            StmtKind::Foreach(s) => self.scan_stmt_for_defines(&s.body),
            StmtKind::Switch(s) => {
                for case in s.body.cases.iter() {
                    self.scan_stmts_for_defines(&case.body);
                }
            }
            StmtKind::TryCatch(t) => {
                self.scan_stmts_for_defines(&t.body.stmts);
                for catch in t.catches.iter() {
                    self.scan_stmts_for_defines(&catch.body.stmts);
                }
                if let Some(finally) = &t.finally {
                    self.scan_stmts_for_defines(&finally.stmts);
                }
            }
            StmtKind::Block(b) => self.scan_stmts_for_defines(&b.stmts),
            _ => {}
        }
    }
}

impl<'a> OwnedVisitor for DefinitionCollector<'a> {
    type Break = ();

    fn visit_program(&mut self, program: &Program) -> ControlFlow<()> {
        walk_owned_program(self, program)
    }

    fn visit_stmt(&mut self, stmt: &php_ast::owned::Stmt) -> ControlFlow<()> {
        if self.stmt_depth == 0
            && !matches!(
                stmt.kind,
                StmtKind::Namespace(_)
                    | StmtKind::Use(_)
                    | StmtKind::Function(_)
                    | StmtKind::Class(_)
                    | StmtKind::Interface(_)
                    | StmtKind::Trait(_)
                    | StmtKind::Enum(_)
            )
        {
            self.collect_global_writes(std::slice::from_ref(stmt), true);
        }
        match &stmt.kind {
            StmtKind::Namespace(ns) => {
                let new_ns = ns
                    .name
                    .as_ref()
                    .map(|n| name_to_string_owned(n).into_owned());
                if self.first_namespace.is_none() {
                    self.first_namespace = new_ns.clone();
                }
                self.ns_blocks.push(NsBlockBuilder {
                    start: stmt.span.start,
                    namespace: new_ns.as_deref().map(Arc::from),
                    imports: ImportMaps::default(),
                });
                self.namespace = new_ns;
                match &ns.body {
                    php_ast::owned::NamespaceBody::Braced(stmts) => {
                        // Save and restore use aliases per namespace block
                        let saved_aliases = self.use_aliases.clone();
                        self.use_aliases.clear();
                        let flow = self.process_stmts(&stmts.stmts);
                        self.use_aliases = saved_aliases;
                        flow?;
                    }
                    // Simple namespace — affects all subsequent declarations
                    php_ast::owned::NamespaceBody::Simple if self.ns_blocks.len() > 1 => {
                        self.use_aliases.clear();
                    }
                    _ => {}
                }
            }

            StmtKind::Use(use_decl) => {
                use php_ast::ast::UseKind;
                for item in use_decl.uses.iter() {
                    if item.alias.is_none()
                        && item.name.part_count() == 1
                        && self.namespace.is_none()
                    {
                        self.issues.add(Issue::new(
                            mir_issues::IssueKind::UseStatementHasNoEffect {
                                name: item.name.join_parts(),
                            },
                            self.location(item.span.start, item.span.end),
                        ));
                    }
                    let full_name = item.name.join_parts();
                    let alias = item
                        .alias
                        .as_ref()
                        .and_then(|a| a.as_str())
                        .unwrap_or_else(|| full_name.rsplit('\\').next().unwrap_or(&full_name));
                    let kind = item.kind.unwrap_or(use_decl.kind);
                    self.accumulated_imports.insert(kind, alias, &full_name);
                    if let Some(block) = self.ns_blocks.last_mut() {
                        block.imports.insert(kind, alias, &full_name);
                    }
                    if kind == UseKind::Normal {
                        self.use_aliases.insert(alias.to_string(), full_name);
                    }
                }
            }

            StmtKind::Function(decl) => {
                self.collect_function(decl, stmt.span);
            }

            StmtKind::Global(_) => {
                self.collect_global_stmt(stmt);
            }

            StmtKind::Class(decl) => {
                return self.collect_class(decl, stmt.span);
            }

            StmtKind::Interface(decl) => {
                return self.collect_interface(decl, stmt.span);
            }

            StmtKind::Trait(decl) => {
                return self.collect_trait(decl, stmt.span);
            }

            StmtKind::Enum(decl) => {
                return self.collect_enum(decl, stmt.span);
            }

            StmtKind::Const(items) => {
                for item in items.iter() {
                    let const_doc = item
                        .doc_comment
                        .as_ref()
                        .map(|c| crate::parser::DocblockParser::parse(&c.text))
                        .unwrap_or_default();
                    let const_doc_span = item
                        .doc_comment
                        .as_ref()
                        .map(|c| c.span.start)
                        .unwrap_or(item.span.start);
                    self.emit_docblock_issues(&const_doc, const_doc_span);
                    if !self.version_allows(&const_doc) {
                        continue;
                    }
                    let name_str = item.name.as_str().unwrap_or_default();
                    let fqn: Arc<str> = if let Some(ns) = &self.namespace {
                        format!("{}\\{}", ns, name_str).into()
                    } else {
                        Arc::from(name_str)
                    };
                    let const_type =
                        infer_const_value(self, &item.value.kind).unwrap_or_else(Type::mixed);
                    self.slice.constants.push((fqn, const_type));
                }
            }

            // Collect top-level define('NAME', value) calls as global constants.
            // phpstorm-stubs uses this form extensively in *_defines.php files.
            StmtKind::Expression(expr) => {
                self.try_collect_define(stmt, expr);
                self.try_collect_class_alias(expr);
            }

            // Recurse through control-flow wrappers (`if`/`while`/`for`/`foreach`/
            // `do`/`switch`/`try`/blocks) so a declaration nested inside one is
            // collected identically to a top-level declaration. This is what makes
            // Laravel's global helpers visible: every one is declared inside an
            // `if (! function_exists('foo')) { function foo() {} }` guard, as are
            // Symfony polyfills and WordPress pluggable functions. Indexing is
            // unconditional — the guard is a runtime concern (which copy wins when
            // the file loads), irrelevant to static symbol candidacy, and the
            // codebase dedups by FQCN so a polyfill declared in several packages
            // produces no redeclaration noise.
            //
            // `walk_owned_stmt` only re-enters `visit_stmt` for nested statements;
            // it never reaches a declaration's own body because the `Function`/
            // `Class`/`Interface`/`Trait`/`Enum` arms above return without walking.
            // Closures and anonymous classes live in expressions, which `visit_expr`
            // (below) deliberately does not descend into — so a function declared
            // inside a closure is not wrongly registered at file scope.
            _ => {
                self.stmt_depth += 1;
                let flow = crate::recursion::walk_stmt(self, stmt);
                self.stmt_depth -= 1;
                return flow;
            }
        }
        ControlFlow::Continue(())
    }

    /// The collector registers statement-level declarations only; it has no
    /// reason to look inside expressions. Overriding this to a no-op stops the
    /// control-flow recursion in `visit_stmt` from descending into closure and
    /// arrow-function bodies (reached via `walk_owned_stmt`'s expression walk),
    /// which would otherwise register locally-scoped declarations at file scope.
    fn visit_expr(&mut self, _expr: &php_ast::owned::Expr) -> ControlFlow<()> {
        ControlFlow::Continue(())
    }
}

impl<'a> DefinitionCollector<'a> {
    fn build_method_storage(
        &mut self,
        m: &php_ast::owned::MethodDecl,
        class_fqcn: &str,
        span: Option<&php_ast::Span>,
        aliases: Option<&FxHashMap<String, Type>>,
        class_template_params: &[TemplateParam],
    ) -> Option<MethodDef> {
        let doc = self.parse_callable_docblock(m.doc_comment.as_ref());
        let globals = self.collect_doc_globals(&doc);

        if let Some(c) = m.doc_comment.as_ref() {
            self.emit_docblock_issues(&doc, c.span.start);
        }

        if m.modifiers.is_final
            && m.modifiers.visibility == Some(AstVisibility::Private)
            && !m
                .name
                .as_str()
                .is_some_and(|n| n.eq_ignore_ascii_case("__construct"))
        {
            self.issues.add(Issue::new(
                mir_issues::IssueKind::PrivateFinalMethod {
                    class: class_fqcn.to_string(),
                    method: m.name.as_str().unwrap_or_default().to_string(),
                },
                self.location(m.name.span.start, m.name.span.end),
            ));
        }

        // A bodiless non-abstract method is an interface's, which must be public anyway.
        let interface_method = m.body.is_none() && !m.modifiers.is_abstract;
        if !interface_method
            && m.modifiers
                .visibility
                .is_some_and(|v| v != AstVisibility::Public)
        {
            if let Some(name) = m.name.as_str().filter(|n| is_public_magic_method(n)) {
                self.issues.add(Issue::new(
                    mir_issues::IssueKind::NonPublicMagicMethod {
                        class: class_fqcn.to_string(),
                        method: name.to_string(),
                    },
                    self.location(m.name.span.start, m.name.span.end),
                ));
            }
        }

        if !self.version_allows(&doc) || !self.version_attr_available(&m.attributes) {
            return None;
        }

        // Merge method-level type aliases with the class-level ones. Method aliases
        // (defined via `@psalm-type` / `@phpstan-type` on the method docblock) take
        // precedence; class aliases fill in the rest.
        let method_type_aliases = self.build_type_aliases(&doc);
        let merged_aliases: FxHashMap<String, mir_types::Type> = if method_type_aliases.is_empty() {
            aliases.cloned().unwrap_or_default()
        } else {
            let mut merged = aliases.cloned().unwrap_or_default();
            merged.extend(method_type_aliases);
            merged
        };
        let effective_aliases: Option<&FxHashMap<String, mir_types::Type>> =
            if merged_aliases.is_empty() {
                None
            } else {
                Some(&merged_aliases)
            };

        // Build combined template name set before param resolution so docblock param types
        // that reference class-level template params (e.g. `TRelatedModel`) are stored as
        // TTemplateParam instead of being wrongly namespace-qualified.
        // Includes both method-level and class-level template names.
        let template_names: rustc_hash::FxHashSet<String> = doc
            .templates
            .iter()
            .map(|(n, _, _, _)| n.to_string())
            .chain(
                class_template_params
                    .iter()
                    .map(|tp| tp.name.as_ref().to_string()),
            )
            .collect();

        // Extract template params; bounds are resolved with template-awareness so a bound
        // that is itself a template param (e.g. `@template T of A` where A is another
        // template) is stored as TTemplateParam rather than being wrongly FQN-qualified.
        let template_params: Vec<TemplateParam> = doc
            .templates
            .iter()
            .map(|(name, bound, variance, default)| TemplateParam {
                name: name.as_str().into(),
                bound: wrap_template_bound(bound.clone().map(|b| {
                    let b = match effective_aliases {
                        Some(a) => expand_aliases_only(b, a),
                        None => b,
                    };
                    Self::fill_self_static_parent(
                        self.resolve_union_doc_with_templates(
                            b,
                            &template_names,
                            class_fqcn,
                            class_template_params,
                        ),
                        class_fqcn,
                    )
                })),
                default: wrap_template_bound(default.clone().map(|d| {
                    let d = match effective_aliases {
                        Some(a) => expand_aliases_only(d, a),
                        None => d,
                    };
                    Self::fill_self_static_parent(
                        self.resolve_union_doc_with_templates(
                            d,
                            &template_names,
                            class_fqcn,
                            class_template_params,
                        ),
                        class_fqcn,
                    )
                })),
                defining_entity: class_fqcn.into(),
                variance: *variance,
            })
            .collect();

        // Combined param list for bound lookup: method-level first (they shadow class-level),
        // then class-level. Used only for resolve_union_doc_with_templates, not stored in MethodDef.
        let combined_template_params: Vec<TemplateParam>;
        let template_params_for_resolve: &[TemplateParam] = if class_template_params.is_empty() {
            &template_params
        } else {
            combined_template_params = template_params
                .iter()
                .chain(
                    class_template_params
                        .iter()
                        .filter(|ctp| !template_params.iter().any(|tp| tp.name == ctp.name)),
                )
                .cloned()
                .collect();
            &combined_template_params
        };

        let mut params = Vec::new();
        let mut local_scalar = 0usize;
        let mut local_complex = 0usize;
        let mut local_defaults = 0usize;
        for p in m.params.iter() {
            // phpstorm-stubs `#[PhpStormStubsElementAvailable]`: omit a param
            // that does not exist at the target version (preserves arity).
            if !self.version_attr_available(&p.attributes) {
                continue;
            }
            let param_name = p.name.as_str().unwrap_or_default();
            let has_native_type =
                p.type_hint.is_some() || self.version_attr_type_string(&p.attributes).is_some();
            let native_ty = self.resolve_union_opt(
                p.type_hint
                    .as_ref()
                    .map(|h| type_from_hint_owned(h, Some(class_fqcn))),
            );
            let doc_type_raw = doc
                .get_param_type_string(param_name)
                .map(|s| Arc::<str>::from(s.trim()));
            let doc_ty = doc.get_param_type(param_name).cloned().map(|u| {
                // Expand type aliases first (no FQN change), then run
                // template-aware resolution — same order as @return
                // below, so a bare name matching a class/method
                // template param (e.g. `TRelatedModel`) becomes a
                // TTemplateParam, and any other bare class name (e.g.
                // a same-namespace sibling class) is FQN-qualified
                // instead of left relative. Real global builtins like
                // `Closure` are exempted in `resolve_type_name`.
                let expanded =
                    effective_aliases.map_or(u.clone(), |a| expand_aliases_only(u.clone(), a));
                let doc_ty = self.resolve_union_doc_with_templates(
                    expanded,
                    &template_names,
                    class_fqcn,
                    template_params_for_resolve,
                );
                // When the native hint is a concrete scalar and the docblock has only
                // atoms from a different scalar family (e.g. `@param int` + `bool` hint),
                // the PHP type hint is the runtime truth — prefer it over the docblock.
                if !p.variadic
                    && native_ty
                        .as_ref()
                        .is_some_and(|n| docblock_contradicts_native(n, &doc_ty))
                {
                    return native_ty.clone().unwrap();
                }
                // Partial conflict (e.g. `@param int|string` on a native `int`
                // hint): strip the atoms foreign to the hint's family instead
                // of storing the raw union.
                let mut doc_ty = match native_ty.as_ref() {
                    Some(n) => {
                        preserve_native_nullability(n, resolve_docblock_scalar_conflict(n, doc_ty))
                    }
                    None => doc_ty,
                };
                // Mark the type as docblock-sourced so signature checks (e.g.
                // param contravariance) can tell a `@param` refinement apart
                // from a native type hint.
                doc_ty = per_argument_variadic_doc_type(
                    p.variadic,
                    native_ty.as_ref(),
                    doc_type_raw.as_deref(),
                    doc_ty,
                );
                add_null_default(
                    &mut doc_ty,
                    native_ty.as_ref(),
                    p.default.as_ref().filter(|_| !p.by_ref),
                );
                doc_ty.from_docblock = true;
                Self::fill_self_static_parent(doc_ty, class_fqcn)
            });
            // phpstorm-stubs `#[LanguageLevelTypeAware]` type override wins unless the docblock refines it.
            let ty = match self
                .version_attr_type_string(&p.attributes)
                .map(|s| crate::parser::docblock::parse_type_string(&s))
            {
                Some(attr_ty) => Some(refine_version_attr_type(
                    attr_ty,
                    doc_ty,
                    template_params_for_resolve,
                )),
                None => doc_ty.or(native_ty),
            };
            if let Some(ty_ref) = &ty {
                if is_simple_scalar(ty_ref) {
                    local_scalar += 1;
                } else {
                    local_complex += 1;
                }
            }
            let has_default = p.default.is_some();
            if has_default {
                local_defaults += 1;
            }

            let out_ty = doc.get_out_param_type(param_name).cloned().map(|u| {
                let expanded =
                    effective_aliases.map_or(u.clone(), |a| expand_aliases_only(u.clone(), a));
                let mut resolved = self.resolve_union_doc_with_templates(
                    expanded,
                    &template_names,
                    class_fqcn,
                    template_params_for_resolve,
                );
                resolved.from_docblock = true;
                Self::fill_self_static_parent(resolved, class_fqcn)
            });
            let closure_this = doc.get_closure_this_type(param_name).cloned().map(|u| {
                let mut resolved = self.resolve_union_doc_with_templates(
                    u,
                    &template_names,
                    class_fqcn,
                    template_params_for_resolve,
                );
                resolved.from_docblock = true;
                Self::fill_self_static_parent(resolved, class_fqcn)
            });
            let ty_is_docblock = ty.as_ref().is_some_and(|t| t.from_docblock);
            let (ty, out_ty) = stub_out_param_types(
                &self.file,
                p.by_ref,
                has_default,
                has_native_type,
                ty,
                out_ty,
            );
            params.push(DeclaredParam {
                name: Name::new(param_name),
                ty: mir_codebase::wrap_param_type(ty),
                out_ty: mir_codebase::wrap_param_type(out_ty),
                closure_this: mir_codebase::wrap_param_type(closure_this),
                doc_type_raw: doc_type_raw.filter(|_| ty_is_docblock),
                doc_type_file: ty_is_docblock.then(|| self.file.clone()),
                has_default,
                default_text: p
                    .default
                    .as_ref()
                    .and_then(|d| crate::parser::span_text(self.source, d.span))
                    .map(Arc::from),
                is_variadic: p.variadic,
                is_byref: p.by_ref,
                is_optional: has_default || p.variadic,
            });
        }
        if local_scalar > 0 {
            SCALAR_PARAM_COUNT.fetch_add(local_scalar, Relaxed);
        }
        if local_complex > 0 {
            COMPLEX_PARAM_COUNT.fetch_add(local_complex, Relaxed);
        }
        if local_defaults > 0 {
            PARAM_WITH_DEFAULT.fetch_add(local_defaults, Relaxed);
        }

        // Same func_get_args detection as for free functions (see collector/function.rs).
        let last_is_variadic = params.last().is_some_and(|p| p.is_variadic);
        if !last_is_variadic {
            let body_stmts = m
                .body
                .as_deref()
                .map(|b| b.stmts.as_ref())
                .unwrap_or_default();
            if crate::collector::function::stmts_use_func_get_args(body_stmts) {
                params.push(DeclaredParam {
                    closure_this: None,
                    name: mir_types::Name::new("..."),
                    ty: None,
                    out_ty: None,
                    doc_type_raw: None,
                    doc_type_file: None,
                    has_default: false,
                    default_text: None,
                    is_variadic: true,
                    is_byref: false,
                    is_optional: true,
                });
            }
        }

        // phpstorm-stubs `#[LanguageLevelTypeAware]` return type wins unless the docblock
        // refines it, routed through the same resolution + self/static/parent filling.
        let attr_return = self.version_attr_type_string(&m.attributes).map(|s| {
            let mut ty = refine_version_attr_type(
                crate::parser::docblock::parse_type_string(&s),
                doc.return_type.clone(),
                template_params_for_resolve,
            );
            ty.from_docblock = true;
            ty
        });
        let return_type = match (
            attr_return.or_else(|| doc.return_type.clone()),
            m.return_type.as_ref(),
        ) {
            (Some(ty), Some(h))
                if scalar_docblock_contradicts_object(
                    &type_from_hint_owned(h, Some(class_fqcn)),
                    &ty,
                ) =>
            {
                self.resolve_union_opt(Some(type_from_hint_owned(h, Some(class_fqcn))))
            }
            (Some(ty), hint) => {
                let mut ty = match hint {
                    Some(h) => {
                        strip_docblock_resource(&type_from_hint_owned(h, Some(class_fqcn)), ty)
                    }
                    None => ty,
                };
                ty.from_docblock = true;
                // Expand type aliases first (no FQN change), then resolve.
                let expanded =
                    effective_aliases.map_or(ty.clone(), |a| expand_aliases_only(ty.clone(), a));
                // Template-aware resolution even with no templates in scope: it
                // FQN-qualifies class names in generic return types (e.g.
                // `Builder<static>` on a template-free method), which the plain
                // doc resolution leaves relative — and nothing downstream
                // resolves a stored return type against its declaring file.
                let resolved = self.resolve_union_doc_with_templates(
                    expanded,
                    &template_names,
                    class_fqcn,
                    template_params_for_resolve,
                );
                Some(Self::fill_self_static_parent(resolved, class_fqcn))
            }
            (None, Some(h)) => {
                self.resolve_union_opt(Some(type_from_hint_owned(h, Some(class_fqcn))))
            }
            (None, None) => None,
        };
        // A `@return T` hides the native hint, which is the only bound an unbound `T` has.
        let native_return = return_type
            .as_ref()
            .filter(|ty| {
                ty.types
                    .iter()
                    .any(|a| matches!(a, Atomic::TTemplateParam { .. }))
            })
            .and(m.return_type.as_ref())
            .and_then(|h| self.resolve_union_opt(Some(type_from_hint_owned(h, Some(class_fqcn)))))
            .filter(|ty| !ty.is_mixed())
            .map(Box::new);

        let throws = self.resolve_throws(&doc.throws, effective_aliases);

        // Resolve `@if-this-is` while the template-param borrow is still live
        // (it must not outlive the `template_params` move into MethodDef below).
        let if_this_is_resolved: Option<Arc<Type>> = doc.if_this_is.clone().map(|mut ty| {
            ty.from_docblock = true;
            // Expand type aliases first, matching every other type position
            // (@param/@return/template bounds) — this and @psalm-self-out
            // below were the only two still skipping it.
            let ty = effective_aliases.map_or(ty.clone(), |a| expand_aliases_only(ty, a));
            let resolved = if template_names.is_empty() {
                self.resolve_union_doc(ty)
            } else {
                self.resolve_union_doc_with_templates(
                    ty,
                    &template_names,
                    class_fqcn,
                    template_params_for_resolve,
                )
            };
            Arc::new(Self::fill_self_static_parent(resolved, class_fqcn))
        });

        // Resolve `@psalm-self-out` the same way as `@if-this-is` above.
        let self_out_resolved: Option<Arc<Type>> = doc.self_out.clone().map(|mut ty| {
            ty.from_docblock = true;
            let ty = effective_aliases.map_or(ty.clone(), |a| expand_aliases_only(ty, a));
            let resolved = if template_names.is_empty() {
                self.resolve_union_doc(ty)
            } else {
                self.resolve_union_doc_with_templates(
                    ty,
                    &template_names,
                    class_fqcn,
                    template_params_for_resolve,
                )
            };
            Arc::new(Self::fill_self_static_parent(resolved, class_fqcn))
        });

        let assertions = {
            let explicit = self.build_assertions(
                &doc,
                effective_aliases,
                &template_names,
                template_params_for_resolve,
                class_fqcn,
            );
            if !explicit.is_empty() {
                explicit
            } else {
                let predicate = annotation::synthesize_predicate_assertions(m);
                match &m.body {
                    Some(body) if predicate.is_empty() => {
                        annotation::synthesize_instanceof_assertions(&m.params, &body.stmts, |e| {
                            self.instanceof_class_name(e, Some(class_fqcn))
                        })
                    }
                    _ => predicate,
                }
            }
        };

        let method_name = m.name.as_str().unwrap_or_default();
        let is_override = self.has_override_attribute(&m.attributes);
        // PHPUnit invokes `@dataProvider`/`#[DataProvider]` targets by name via
        // reflection, so they never get an ordinary call-site reference.
        let mut data_provider_targets: Vec<Arc<str>> = doc
            .data_providers
            .iter()
            .map(|s| Arc::from(s.as_str()))
            .collect();
        data_provider_targets.extend(m.attributes.iter().filter_map(|a| {
            let is_data_provider = a.name.last_part().eq_ignore_ascii_case("DataProvider");
            if !is_data_provider {
                return None;
            }
            match a.args.first().and_then(|arg| arg.value()).map(|v| &v.kind) {
                Some(php_ast::owned::ExprKind::String(s)) => Some(Arc::from(s.as_str())),
                _ => None,
            }
        }));
        Some(MethodDef {
            name: Arc::from(method_name),
            fqcn: class_fqcn.into(),
            params: Arc::from(params.into_boxed_slice()),
            return_type: wrap_return_type(return_type),
            inferred_return_type: None,
            native_return,
            visibility: Self::convert_visibility(m.modifiers.visibility),
            is_static: m.modifiers.is_static,
            is_abstract: m.modifiers.is_abstract,
            is_final: m.modifiers.is_final,
            is_constructor: method_name == "__construct",
            template_params,
            assertions,
            throws,
            throws_void: doc.throws_void(),
            immediately_invoked_params: doc
                .immediately_invoked_params
                .iter()
                .map(|n| Arc::from(n.as_str()))
                .collect(),
            deprecated: self.deprecation(doc.deprecated.as_deref(), &m.attributes),
            is_internal: doc.is_internal,
            internal_scope: doc.internal_scope.as_deref().map(Arc::from),
            is_pure: doc.is_pure || self.pure_attr(&m.attributes),
            is_impure: doc.is_impure,
            no_named_arguments: doc.no_named_arguments,
            is_override,
            no_discard: self.no_discard_attribute(&m.attributes),
            is_virtual: false,
            location: span.map(|s| self.location(s.start, s.end)),
            docstring: if doc.description.trim().is_empty() {
                None
            } else {
                Some(Arc::from(doc.description.as_str()))
            },
            tag_descriptions: self.tag_descriptions(&doc),
            globals,
            taint_sink_params: doc
                .taint_sinks
                .iter()
                .map(|(param, kind)| (Arc::from(param.as_str()), Arc::from(kind.as_str())))
                .collect(),
            is_taint_source: doc.is_taint_source,
            taint: doc.taint_annotations(),
            if_this_is: if_this_is_resolved,
            self_out: self_out_resolved,
            is_inherit_doc: doc.is_inherit_doc,
            returns_by_ref: m.by_ref,
            is_mutation_free: doc.is_mutation_free,
            is_external_mutation_free: doc.is_external_mutation_free,
            inferred_mutation_free: false,
            inferred_this_writes: None,
            data_provider_targets,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_and_collect_slice(file: &str, src: &str) -> StubSlice {
        let result = php_rs_parser::parse(src);
        let collector =
            DefinitionCollector::new_for_slice(Arc::from(file), src, &result.source_map);
        let (slice, _) = collector.collect_slice(&result.program);
        slice
    }

    // These three tests guard the DefinitionCollector → StubSlice contract for
    // namespace and import data.
    //
    // Background: collect_slice is the pure output path used by incremental /
    // salsa pipelines (LSP, re_analyze_file). For StubSlice-based consumers to
    // produce correct diagnostics, the slice must carry the same namespace and
    // import data that project.rs collects via its separate AST walk. If either
    // field is missing from the slice, StatementsAnalyzer receives empty maps
    // during body analysis and emits false UndefinedClass diagnostics for use-aliased
    // or same-namespace classes.

    #[test]
    fn collect_slice_captures_namespace() {
        // The first namespace declaration must end up in slice.namespace so
        // that file_namespace() can derive it via collect_file_definitions.
        let slice = parse_and_collect_slice(
            "src/Service.php",
            "<?php\nnamespace App\\Service;\nclass Handler {}\n",
        );
        assert_eq!(
            slice.namespace.as_deref(),
            Some("App\\Service"),
            "collect_slice must capture the file namespace"
        );
    }

    #[test]
    fn collect_slice_captures_use_imports() {
        let slice = parse_and_collect_slice(
            "src/Handler.php",
            "<?php\nnamespace App\\Service;\nuse App\\Model\\Entity;\nuse App\\Repository\\EntityRepo as Repo;\nclass Handler {}\n",
        );
        let imports = &slice.class_imports;
        assert_eq!(
            imports
                .get(&mir_types::Name::new("Entity"))
                .map(|s| s.as_str()),
            Some("App\\Model\\Entity"),
            "collect_slice must capture plain use import"
        );
        assert_eq!(
            imports
                .get(&mir_types::Name::new("Repo"))
                .map(|s| s.as_str()),
            Some("App\\Repository\\EntityRepo"),
            "collect_slice must capture aliased use import"
        );
    }

    #[test]
    fn collect_slice_keeps_one_import_map_per_use_kind() {
        let slice = parse_and_collect_slice(
            "src/Handler.php",
            concat!(
                "<?php\n",
                "namespace App\\Service;\n",
                "use App\\Model\\Entity;\n",
                "use function App\\Helpers\\foo;\n",
                "use const App\\Helpers\\BAR;\n",
                "use App\\Helpers\\{Baz, function qux, const QUUX};\n",
                "use function Fns\\x;\n",
                "use const Consts\\x;\n",
                "class Handler {}\n",
            ),
        );
        let entries = |map: &FxHashMap<mir_types::Name, mir_types::Name>| {
            let mut v: Vec<(String, String)> = map
                .iter()
                .map(|(a, t)| (a.as_str().to_string(), t.as_str().to_string()))
                .collect();
            v.sort();
            v
        };
        let pairs = |p: &[(&str, &str)]| -> Vec<(String, String)> {
            p.iter()
                .map(|(a, t)| (a.to_string(), t.to_string()))
                .collect()
        };
        assert_eq!(
            entries(&slice.class_imports),
            pairs(&[
                ("Baz", "App\\Helpers\\Baz"),
                ("Entity", "App\\Model\\Entity")
            ])
        );
        assert_eq!(
            entries(&slice.function_imports),
            pairs(&[
                ("foo", "App\\Helpers\\foo"),
                ("qux", "App\\Helpers\\qux"),
                ("x", "Fns\\x")
            ])
        );
        assert_eq!(
            entries(&slice.const_imports),
            pairs(&[
                ("BAR", "App\\Helpers\\BAR"),
                ("QUUX", "App\\Helpers\\QUUX"),
                ("x", "Consts\\x")
            ])
        );
    }

    #[test]
    fn collect_slice_captures_namespace_none_when_no_namespace() {
        // Global-scope files have no namespace declaration; slice.namespace must
        // be None so file_namespace() correctly returns None for global-scope files.
        let slice = parse_and_collect_slice("src/global.php", "<?php\nfunction foo(): void {}\n");
        assert!(
            slice.namespace.is_none(),
            "collect_slice must not set namespace for global-scope files"
        );
    }

    #[test]
    fn trait_require_extends_is_collected() {
        let src = r#"<?php
class Model {}

/**
 * @psalm-require-extends Model
 */
trait HasTimestamps {}
"#;
        let slice = parse_and_collect_slice("test.php", src);
        let tr = slice
            .traits
            .iter()
            .find(|tr| tr.fqcn.as_ref() == "HasTimestamps")
            .expect("HasTimestamps should be collected");
        assert_eq!(
            tr.require_extends,
            vec![std::sync::Arc::from("Model")],
            "require_extends should contain Model"
        );
    }

    #[test]
    fn trait_require_extends_via_project_analyzer() {
        let src = r#"<?php
/** @psalm-require-extends Model */
trait HasTimestamps {
    public function touch(): void {}
}

class Model {}

class NotAModel {
    use HasTimestamps;
}
"#;
        let result = crate::test_utils::check(src);
        assert!(
            result.iter().any(|i| i.kind.name() == "InvalidTraitUse"),
            "Expected InvalidTraitUse issue"
        );
    }
}
