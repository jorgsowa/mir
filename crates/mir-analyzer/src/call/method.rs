use crate::ast_ext::ArgExt as _;
use std::sync::Arc;

use php_ast::owned::{Expr, ExprKind, MethodCallExpr};
use php_ast::Span;

use crate::narrowing::{extract_any_prop_access, extract_expr_guard_key};
use crate::taint::{classify_method_sink, reaches_sink};
use mir_codebase::definitions::{
    Assertion, AssertionKind, DeclaredParam, TemplateParam, Visibility,
};
use mir_issues::{IssueKind, Severity};
use mir_types::{Atomic, Name, Type};

use crate::expr::ExpressionAnalyzer;
use crate::flow_state::FlowState;
use crate::generic::{
    build_class_bindings, check_template_bounds_with_inheritance, infer_template_bindings,
};
use crate::symbol::ReferenceKind;

use super::args::{
    check_args, check_method_visibility, distinct_spans_for_expansion, expand_sole_spread_arg,
    expr_can_be_passed_by_reference_owned, substitute_static_in_return, CheckArgsParams,
};
use super::CallAnalyzer;

/// Template bindings from the receiver's type args, including inherited ones.
///
/// A plain subclass that doesn't redeclare `@template` (`class IntBox extends
/// Box {}`) still carries `receiver_type_params` positioned against Box's own
/// template list, so binding must walk up to that same ancestor.
fn receiver_class_bindings(
    db: &dyn crate::db::MirDatabase,
    fqcn: &str,
    receiver_type_params: &[Type],
    class_tps: &[TemplateParam],
    template_scope: &str,
) -> rustc_hash::FxHashMap<Name, Type> {
    let mut bindings = build_class_bindings(class_tps, receiver_type_params);
    let receiver_bindings = bindings.clone();
    let inherited_bindings = crate::db::inherited_template_bindings(db, fqcn, &bindings);
    if template_scope == fqcn {
        // Declared on the receiver's own class: its own template wins over a
        // same-named ancestor template.
        for (k, v) in inherited_bindings {
            bindings.entry(k).or_insert(v);
        }
    } else {
        // Inherited method: the owner's template scope wins.
        bindings.extend(inherited_bindings);
        // Same-named templates of unrelated ancestors must not shadow the scope class's.
        crate::db::rebind_scope_templates(
            db,
            fqcn,
            &receiver_bindings,
            template_scope,
            &mut bindings,
        );
    }
    bindings
}

/// Rebind of an inline closure literal receiver: `(function () {...})->bindTo($o, ...)`/`->call($o)`.
fn inline_closure_rebind(
    ea: &ExpressionAnalyzer<'_>,
    call: &MethodCallExpr,
    ctx: &FlowState,
) -> Option<super::ClosureRebind> {
    let ExprKind::Identifier(method) = &call.method.kind else {
        return None;
    };
    if !super::is_closure_literal(&call.object) {
        return None;
    }
    let arg = |i: usize| call.args.get(i).and_then(|a| a.value());
    if method.eq_ignore_ascii_case("bindTo") {
        super::closure_rebind(ea.db, &ea.file, ctx, arg(0), arg(1))
    } else if method.eq_ignore_ascii_case("call") {
        super::closure_rebind(ea.db, &ea.file, ctx, arg(0), None)
    } else {
        None
    }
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
/// Whether `ns` is `scope` or a namespace nested in it.
pub(crate) fn namespace_within(ns: Option<&str>, scope: &str) -> bool {
    let ns = ns.unwrap_or("").trim_start_matches('\\');
    let scope = scope.trim_start_matches('\\');
    ns.len() >= scope.len()
        && ns[..scope.len()].eq_ignore_ascii_case(scope)
        && (ns.len() == scope.len() || ns.as_bytes()[scope.len()] == b'\\')
}

fn namespace_root(ns: Option<&str>) -> Option<&str> {
    ns.map(|n| n.trim_start_matches('\\'))
        .and_then(|n| n.split('\\').next())
        .filter(|seg| !seg.is_empty())
}

pub(crate) struct ResolvedMethod {
    pub(crate) owner_fqcn: Arc<str>,
    /// Class whose `@template` names `return_ty_raw`/`params` are written in (the `@inheritDoc` source when inherited).
    pub(crate) template_scope: Arc<str>,
    pub(crate) name: Arc<str>,
    pub(crate) visibility: Visibility,
    pub(crate) deprecated: Option<Arc<str>>,
    pub(crate) is_internal: bool,
    /// `@psalm-internal` namespace of the method, or else of its class.
    pub(crate) internal_scope: Option<Arc<str>>,
    pub(crate) is_static: bool,
    pub(crate) is_abstract: bool,
    /// Declared by a docblock `@method`.
    pub(crate) is_virtual: bool,
    pub(crate) is_pure: bool,
    pub(crate) is_mutation_free: bool,
    pub(crate) is_external_mutation_free: bool,
    pub(crate) inferred_mutation_free: bool,
    pub(crate) inferred_this_writes:
        Option<Vec<(Arc<str>, mir_codebase::definitions::PropertyWrite)>>,
    pub(crate) params: Vec<DeclaredParam>,
    pub(crate) template_params: Vec<TemplateParam>,
    pub(crate) return_ty_raw: Type,
    /// Native hint bounding an unbound class template in `return_ty_raw`.
    pub(crate) native_return: Option<Type>,
    pub(crate) throws: Arc<[Arc<str>]>,
    pub(crate) immediately_invoked_params: Vec<Arc<str>>,
    pub(crate) no_named_arguments: bool,
    pub(crate) no_discard: Option<Arc<str>>,
    pub(crate) taint_sink_params: Vec<(Arc<str>, Arc<str>)>,
    pub(crate) if_this_is: Option<Arc<Type>>,
    pub(crate) self_out: Option<Arc<Type>>,
    pub(crate) assertions: Vec<Assertion>,
}

/// A class template left unbound by a bare receiver (`Foo` for `@template T`) is only as wide as
/// its bound; an unbounded one falls back to the native return hint. Templates in the caller's
/// own scope stay raw.
fn bound_unbound_class_templates(
    ret: Type,
    template_scope: &str,
    in_scope: &rustc_hash::FxHashSet<Name>,
    native: Option<&Type>,
) -> Type {
    if !ret
        .types
        .iter()
        .any(|a| matches!(a, Atomic::TTemplateParam { .. }))
    {
        return ret;
    }
    let mixed = Type::mixed();
    let native = native.unwrap_or(&mixed);
    let mut out = Type::empty();
    out.possibly_undefined = ret.possibly_undefined;
    out.from_docblock = ret.from_docblock;
    for atomic in &ret.types {
        match atomic {
            Atomic::TTemplateParam {
                name,
                as_type,
                defining_entity,
            } if defining_entity.as_ref() == template_scope && !in_scope.contains(name) => {
                let bound = if as_type.is_mixed() {
                    native
                } else {
                    &**as_type
                };
                for bounded in &bound.types {
                    out.add_type(bounded.clone());
                }
            }
            other => out.add_type(other.clone()),
        }
    }
    out
}

/// FQCN of a native (non-docblock) bare object hint like `: Collection`, which
/// an inferred `Collection<int, User>` may refine.
fn bare_native_object_fqcn(native: &Type) -> Option<&mir_types::Name> {
    if native.from_docblock {
        return None;
    }
    match native.types.as_slice() {
        [Atomic::TNamedObject { fqcn, type_params }] if type_params.is_empty() => Some(fqcn),
        _ => None,
    }
}

/// False for a known class-like whose ancestry declares no `@template`, so no
/// inferred type of it can carry type arguments worth refining to.
fn may_take_type_args(db: &dyn crate::db::MirDatabase, fqcn: &mir_types::Name) -> bool {
    let here = crate::db::Fqcn::interned(db, *fqcn);
    *crate::db::ancestry_declares_templates(db, here)
        || crate::db::find_class_like_ref(db, here).is_none()
}

fn inferred_refines_bare_object(native_fqcn: &mir_types::Name, inferred: &Type) -> bool {
    matches!(
        inferred.types.as_slice(),
        [Atomic::TNamedObject { fqcn, type_params }]
            if fqcn == native_fqcn && !type_params.is_empty()
    )
}

/// A bare native `int`/`string` hint, the only kind `inferred_literals_refine_native` can refine.
pub(crate) fn native_may_refine_to_literals(native: &Type) -> bool {
    !native.from_docblock && matches!(native.types.as_slice(), [Atomic::TInt] | [Atomic::TString])
}

/// A native `int`/`string` hint whose body returns only 2+ literals of that kind.
pub(crate) fn inferred_literals_refine_native(native: &Type, inferred: &Type) -> bool {
    if native.from_docblock || inferred.types.len() < 2 {
        return false;
    }
    let is_literal: fn(&Atomic) -> bool = match native.types.as_slice() {
        [Atomic::TInt] => |a| matches!(a, Atomic::TLiteralInt(_)),
        [Atomic::TString] => |a| matches!(a, Atomic::TLiteralString(_)),
        _ => return false,
    };
    inferred.types.iter().all(is_literal)
}

fn is_callable_signature(a: &Atomic) -> bool {
    matches!(a, Atomic::TClosure { .. } | Atomic::TCallable { .. })
}

fn is_bare_callable_hint(a: &Atomic) -> bool {
    match a {
        Atomic::TNamedObject { fqcn, type_params } => {
            type_params.is_empty() && fqcn.eq_ignore_ascii_case("Closure")
        }
        Atomic::TCallable {
            params,
            return_type,
            ..
        } => params.is_none() && return_type.is_none(),
        _ => false,
    }
}

/// Whether `fqcn::method` accepts the call's positional arg count. `None` when
/// the method is unresolved or the call uses spread/named args.
fn positional_arity_fits(
    ea: &ExpressionAnalyzer<'_>,
    call: &MethodCallExpr,
    fqcn: &str,
    method_name: &str,
) -> Option<bool> {
    if call.args.iter().any(|a| a.unpack() || a.name.is_some()) {
        return None;
    }
    let resolved_fqcn: Arc<str> =
        Arc::from(crate::db::resolve_receiver_fqcn(ea.db, &ea.file, fqcn).as_str());
    let method = resolve_method_from_db(
        ea.db,
        &resolved_fqcn,
        &crate::util::php_ident_lowercase(method_name),
    )?;
    let given = call.args.len();
    let required = method
        .params
        .iter()
        .filter(|p| !p.is_optional && !p.is_variadic)
        .count();
    let variadic = method.params.iter().any(|p| p.is_variadic);
    Some(given >= required && (variadic || given <= method.params.len()))
}

/// Whether `ty` references one of `templates` — directly or nested in a
/// generic argument, array element or `class-string<T>`.
fn mentions_template(ty: &Type, templates: &[TemplateParam]) -> bool {
    let is_template = |name: &str| templates.iter().any(|t| t.name.as_ref() == name);
    ty.types.iter().any(|a| match a {
        Atomic::TTemplateParam { name, .. } => is_template(name),
        Atomic::TNamedObject { fqcn, type_params } => {
            (type_params.is_empty() && !fqcn.contains('\\') && is_template(fqcn))
                || type_params.iter().any(|p| mentions_template(p, templates))
        }
        Atomic::TClassString(Some(n)) | Atomic::TInterfaceString(Some(n)) => is_template(n),
        Atomic::TArray { key, value } | Atomic::TNonEmptyArray { key, value } => {
            mentions_template(key, templates) || mentions_template(value, templates)
        }
        Atomic::TList { value } | Atomic::TNonEmptyList { value } => {
            mentions_template(value, templates)
        }
        Atomic::TKeyOf { target } | Atomic::TValueOf { target } => {
            mentions_template(target, templates)
        }
        _ => false,
    })
}

/// Resolve a method via the Salsa db, walking the class ancestor chain.
pub(crate) fn resolve_method_from_db(
    db: &dyn crate::db::MirDatabase,
    fqcn: &Arc<str>,
    method_name_lower: &str,
) -> Option<ResolvedMethod> {
    if let Some((owner_fqcn, storage)) = crate::db::find_method_respecting_precedence(
        db,
        crate::db::Fqcn::from_str(db, fqcn.as_ref()),
        method_name_lower,
    ) {
        let name = storage.name.clone();
        let name_lower = if name.bytes().any(|b| b.is_ascii_uppercase()) {
            Arc::<str>::from(crate::util::php_ident_lowercase(&name))
        } else {
            name.clone()
        };
        let inferred =
            || crate::db::inferred_method_return_type_demand(db, &owner_fqcn, &name_lower);

        // Resolve @inheritDoc: when the method has no docblock-annotated return type
        // or unannotated params, inherit them from the nearest ancestor that has them.
        // A native-hint `mixed` (from_docblock=false) counts as "no docblock type" so
        // that `/** @inheritdoc */ public function f(): mixed {}` still inherits.
        let receiver = crate::db::Fqcn::from_str(db, fqcn.as_ref());
        let owner = crate::db::Fqcn::from_str(db, owner_fqcn.as_ref());
        let parent =
            crate::db::find_inheritdoc_parent(db, receiver, owner, method_name_lower, &storage)
                .or_else(|| {
                    crate::db::find_implicit_doc_parent(
                        db,
                        receiver,
                        owner,
                        method_name_lower,
                        &storage,
                    )
                });

        // A native `void` can't be refined by a parent's docblock.
        let own_has_docblock_return = storage
            .return_type
            .as_deref()
            .is_some_and(|t| t.from_docblock || t.is_void());

        let return_type_file = storage
            .location
            .as_ref()
            .map(|loc| loc.file.as_ref())
            .unwrap_or(fqcn.as_ref());
        let own_return = storage.return_type.clone();
        let return_ty_raw = if own_has_docblock_return {
            own_return
        } else if let Some(parent_return) = parent.as_ref().and_then(|p| p.return_type.clone()) {
            Some(parent_return)
        } else if let Some(native) = own_return {
            let refined = bare_native_object_fqcn(&native)
                .filter(|fqcn| may_take_type_args(db, fqcn))
                .and_then(|fqcn| inferred().filter(|t| inferred_refines_bare_object(fqcn, t)))
                .or_else(|| {
                    // Not overridable, so the body's literals are the full result set.
                    let sealed = storage.is_final || storage.visibility == Visibility::Private;
                    (sealed
                        && !crate::stubs::is_stub_path(return_type_file)
                        && native_may_refine_to_literals(&native))
                    .then(inferred)
                    .flatten()
                    .filter(|t| inferred_literals_refine_native(&native, t))
                });
            Some(refined.unwrap_or(native))
        } else {
            inferred()
        }
        .map(|t| crate::util::reconcile_docblock_builtin_shadow(db, return_type_file, (*t).clone()))
        .unwrap_or_else(Type::mixed);

        let params: Vec<DeclaredParam> = if let Some(ref p) = parent {
            storage
                .params
                .iter()
                .enumerate()
                .map(|(i, own)| {
                    // Inherit parent param type only when the own type is absent
                    // or is a non-docblock `mixed` hint. A concrete native type
                    // hint (e.g. `A $class`) overrides the parent's narrower
                    // docblock refinement to avoid false positives.
                    let own_ty_is_docblock =
                        own.ty.as_deref().map(|t| t.from_docblock).unwrap_or(false);
                    let own_is_mixed_or_absent =
                        own.ty.as_deref().map(|t| t.is_mixed()).unwrap_or(true);
                    let parent_param = crate::db::inheritdoc_param(&p.params, &storage.params, i);
                    // A docblock callable signature (`Closure(T): U`) refines a
                    // bare native `Closure`/`callable` hint, so it is inherited.
                    let parent_refines_own = |parent_ty: &Type| {
                        parent_ty.from_docblock
                            && parent_ty.types.iter().all(is_callable_signature)
                            && own.ty.as_deref().is_some_and(|own_ty| {
                                own_ty.types.iter().all(is_bare_callable_hint)
                            })
                    };
                    // The inherited templates are only bound through the parent's
                    // docblock param types, so those must be inherited too.
                    let parent_binds_inherited_template = |parent_ty: &Type| {
                        storage.template_params.is_empty()
                            && parent_ty.from_docblock
                            && mentions_template(parent_ty, &p.template_params)
                    };
                    if !own_ty_is_docblock {
                        if let Some(parent_param) = parent_param.filter(|pp| {
                            pp.ty.is_some()
                                && (own_is_mixed_or_absent
                                    || pp.ty.as_deref().is_some_and(|t| {
                                        parent_refines_own(t) || parent_binds_inherited_template(t)
                                    }))
                        }) {
                            return DeclaredParam {
                                ty: parent_param.ty.clone(),
                                ..own.clone()
                            };
                        }
                    }
                    own.clone()
                })
                .collect()
        } else {
            storage.params.to_vec()
        };

        let template_params = if storage.template_params.is_empty() {
            parent
                .as_ref()
                .map(|p| p.template_params.clone())
                .unwrap_or_default()
        } else {
            storage.template_params.clone()
        };

        let throws: Arc<[Arc<str>]> = if storage.throws.is_empty() && !storage.throws_void {
            parent
                .as_ref()
                .map(|p| Arc::from(p.throws.as_slice()))
                .unwrap_or_else(|| Arc::from([]))
        } else {
            storage.throws.clone().into()
        };

        // `@inheritDoc` with no own `@if-this-is`/`@psalm-self-out` inherits the
        // ancestor's, same as return type/params/throws above — an override
        // that only exists to narrow visibility or add a body shouldn't have
        // to redeclare these to keep them.
        let if_this_is = storage
            .if_this_is
            .clone()
            .or_else(|| parent.as_ref().and_then(|p| p.if_this_is.clone()));
        let self_out = storage
            .self_out
            .clone()
            .or_else(|| parent.as_ref().and_then(|p| p.self_out.clone()));
        let assertions = if storage.assertions.is_empty() {
            parent
                .as_ref()
                .map(|p| p.assertions.clone())
                .unwrap_or_default()
        } else {
            storage.assertions.clone()
        };
        let param_file = return_type_file;

        let template_scope: Arc<str> = match parent.as_ref() {
            Some(p) if !own_has_docblock_return => p.fqcn.clone(),
            _ => owner_fqcn.clone(),
        };

        let owner_class =
            match crate::db::find_class_like(db, crate::db::Fqcn::from_str(db, &owner_fqcn)) {
                Some(crate::db::ClassLike::Class(c)) => Some(c),
                _ => None,
            };
        // A global-namespace `@internal` class has no root namespace to scope its members to.
        let internal_class = owner_class
            .as_ref()
            .is_some_and(|c| c.is_internal && owner_fqcn.contains('\\'));
        return Some(ResolvedMethod {
            owner_fqcn: owner_fqcn.clone(),
            template_scope,
            name,
            visibility: storage.visibility,
            deprecated: storage.deprecated.clone(),
            is_internal: storage.is_internal || internal_class,
            internal_scope: storage
                .internal_scope
                .clone()
                .or_else(|| owner_class.and_then(|c| c.internal_scope.clone())),
            is_static: storage.is_static,
            is_abstract: storage.is_abstract,
            is_virtual: storage.is_virtual,
            is_pure: crate::db::method_is_pure_in_chain(
                db,
                crate::db::Fqcn::from_str(db, fqcn.as_ref()),
                method_name_lower,
            ),
            // Native `readonly` classes forbid property reassignment after construction at
            // the language level, and PHP enums have no mutable instance state by definition.
            // For both kinds, any non-constructor instance method is mutation-free *by
            // construction* — even without an explicit `@psalm-mutation-free`. Constructors
            // must still be allowed to write their promoted properties.
            //
            // Note: we deliberately don't use the (over-broad) docblock/ancestor
            // `class_is_immutable` predicate here; only language-enforced guarantees make a
            // method mutation-free without an annotation. Otherwise an unannotated third-party
            // mutable object stored in an immutable class would be wrongly treated as pure.
            is_mutation_free: storage.is_mutation_free
                || (!storage.is_constructor
                    && crate::db::owner_type_is_mutation_free_by_construction(
                        db,
                        owner_fqcn.as_ref(),
                    )),
            is_external_mutation_free: storage.is_external_mutation_free,
            inferred_mutation_free: storage.inferred_mutation_free,
            inferred_this_writes: storage.inferred_this_writes.clone(),
            params: params
                .into_iter()
                .map(|p| crate::util::reconcile_declared_param_docblock_shadow(db, param_file, p))
                .collect(),
            template_params,
            return_ty_raw,
            native_return: if own_has_docblock_return {
                storage.native_return.as_deref().cloned()
            } else {
                None
            },
            throws,
            immediately_invoked_params: storage.immediately_invoked_params.clone(),
            no_named_arguments: storage.no_named_arguments,
            no_discard: storage.no_discard.clone(),
            taint_sink_params: storage.taint_sink_params.clone(),
            if_this_is,
            self_out,
            assertions,
        });
    }

    None
}

impl CallAnalyzer {
    pub fn analyze_method_call<'a>(
        ea: &mut ExpressionAnalyzer<'a>,
        call: &MethodCallExpr,
        ctx: &mut FlowState,
        span: Span,
        nullsafe: bool,
    ) -> Type {
        let obj_ty = match inline_closure_rebind(ea, call, ctx) {
            Some(rebind) => {
                let guard =
                    crate::flow_state::ScopeOverrideGuard::apply_rebind(ctx, ea.db, &rebind);
                let ty = ea.analyze(&call.object, ctx);
                guard.restore(ctx);
                ty
            }
            None => ea.analyze(&call.object, ctx),
        };
        // A null receiver in a nullsafe chain skips the arguments.
        if !call.args.is_empty()
            && (nullsafe || receiver_chain_is_nullsafe(&call.object))
            && (obj_ty.is_nullable() || obj_ty.is_mixed())
        {
            let pre = ctx.clone();
            let mut call_ctx = ctx.branch();
            let ty = Self::analyze_method_call_on(ea, call, obj_ty, &mut call_ctx, span, nullsafe);
            *ctx = FlowState::merge_branches(&pre, pre.clone(), Some(call_ctx));
            return ty;
        }
        Self::analyze_method_call_on(ea, call, obj_ty, ctx, span, nullsafe)
    }

    fn analyze_method_call_on<'a>(
        ea: &mut ExpressionAnalyzer<'a>,
        call: &MethodCallExpr,
        obj_ty: Type,
        ctx: &mut FlowState,
        span: Span,
        nullsafe: bool,
    ) -> Type {
        let literal_method;
        let method_name = match &call.method.kind {
            ExprKind::Identifier(name) => name.as_ref(),
            _ => {
                crate::taint::check_callable_target(ea, &call.method, ctx, span);
                let name_ty = ea.analyze(&call.method, ctx);
                // `$m = 'query'; $db->$m($sql)` calls that one method.
                let literal = match name_ty.types.as_slice() {
                    [Atomic::TLiteralString(name)] if is_identifier(name) => Some(name.clone()),
                    _ => None,
                };
                if let Some(name) = literal {
                    literal_method = name;
                    &*literal_method
                } else {
                    ea.check_dynamic_member_name(&name_ty, true, call.method.span);
                    ea.record_dynamic_member_access(&obj_ty, call.method.span);
                    // Analyze arguments so variables used in them are marked as consumed.
                    for arg in &call.args {
                        let Some(value) = arg.value() else { continue };
                        ea.analyze(value, ctx);
                    }
                    return Type::mixed();
                }
            }
        };

        // Flag explicit __construct() calls.
        // Exception: $this->__construct() inside __wakeup/__clone/__unserialize/unserialize is a
        // documented PHP re-initialization pattern (e.g. after unserialization or cloning).
        // `unserialize()` (no leading double underscore) is the legacy Serializable interface
        // method, not a magic method, but the manual documents the same re-init idiom for it.
        if method_name.eq_ignore_ascii_case("__construct") {
            let is_reinit = is_this_reinitialization(call, ctx);
            for atomic in &obj_ty.types {
                if let mir_types::Atomic::TNamedObject { fqcn, .. } = atomic {
                    let exempt = is_reinit && ctx.self_fqcn.as_deref() == Some(fqcn.as_ref());
                    if !exempt {
                        ea.emit(
                            IssueKind::DirectConstructorCall {
                                class: fqcn.to_string(),
                            },
                            Severity::Error,
                            span,
                        );
                    }
                    break;
                }
            }
        }

        // Pre-mark by-reference parameter variables as defined before evaluating
        // the arguments, so passing an undefined variable to an out-parameter
        // (e.g. `$this->fill($out, …)` where the method declares `&$out`) does not
        // produce a false UndefinedVariable. Mirrors the free-function path.
        // `named_object_fqcn()` is `None` for `TIntersection` — collect that
        // candidate's member fqcns too so an intersection receiver isn't
        // silently skipped (mirrors the member-lookup loop above).
        let method_name_lower = crate::util::php_ident_lowercase(method_name);
        let premark_resolved = obj_ty.remove_null().types.iter().find_map(|a| match a {
            mir_types::Atomic::TIntersection { parts } => parts.iter().find_map(|part| {
                part.types.iter().find_map(|inner| {
                    let fqcn = inner.named_object_fqcn()?;
                    let resolved = crate::db::resolve_receiver_fqcn(ea.db, &ea.file, fqcn);
                    resolve_method_from_db(ea.db, &Arc::from(resolved.as_str()), &method_name_lower)
                })
            }),
            _ => {
                let fqcn = a.named_object_fqcn()?;
                let resolved = crate::db::resolve_receiver_fqcn(ea.db, &ea.file, fqcn);
                resolve_method_from_db(ea.db, &Arc::from(resolved.as_str()), &method_name_lower)
            }
        });
        if let Some(ref resolved) = premark_resolved {
            super::premark_byref_arg_vars(&resolved.params, &call.args, ctx);
        }

        // Always analyze arguments — even when the receiver is null/mixed and we
        // return early — so that variable reads inside args are tracked and side
        // effects (taint, etc.) are recorded.
        let mut arg_types = super::ARG_TYPES_BUF
            .with(|b| b.borrow_mut().take())
            .unwrap_or_default();
        arg_types.clear();
        // A sole spread arg over a literal, sequentially-keyed shape (e.g.
        // `$obj->make(...['x', 42])`) can be expanded into one binding per
        // element — captured here (before `spread_element_type` collapses it
        // into a single unioned entry) and expanded inside
        // `resolve_method_return`, mirroring `static_call.rs`/`function.rs`.
        let mut sole_spread_ty: Option<Type> = None;
        // Closure-literal args are typed against the callee's `callable(...)`
        // params, bound through the receiver's type args.
        let callback_ctx = premark_resolved.as_ref().and_then(|resolved| {
            let receiver = obj_ty.remove_null();
            let [Atomic::TNamedObject { fqcn, type_params }] = receiver.types.as_slice() else {
                return None;
            };
            if type_params.is_empty() {
                return None;
            }
            let fqcn = crate::db::resolve_receiver_fqcn(ea.db, &ea.file, fqcn);
            let class_tps = crate::db::class_template_params(ea.db, &fqcn)?;
            let bindings = receiver_class_bindings(
                ea.db,
                &fqcn,
                type_params,
                &class_tps,
                &resolved.template_scope,
            );
            Some((resolved.params.clone(), bindings))
        });
        let receiver_fqcn: Option<String> = match obj_ty.remove_null().types.as_slice() {
            [a] => a.named_object_fqcn().map(|f| f.to_string()),
            _ => None,
        };
        for (arg_index, arg) in call.args.iter().enumerate() {
            // `None` is a PHP 8.6 partial-application placeholder (`?`/`...`)
            // — not yet modeled; keep positional slots aligned with `mixed`.
            let Some(value) = arg.value() else {
                arg_types.push(Type::mixed());
                continue;
            };
            if matches!(
                value.kind,
                ExprKind::Closure(_) | ExprKind::ArrowFunction(_)
            ) && !arg.unpack()
                && arg.name.is_none()
            {
                ea.callback_param_hints = callback_ctx.as_ref().and_then(|(params, bindings)| {
                    super::callback_param_hints(ea, params.get(arg_index)?, bindings)
                });
            }
            let param_rebind = premark_resolved.as_ref().and_then(|r| {
                super::closure_this_param_rebind(
                    &r.params,
                    arg_index,
                    arg,
                    receiver_fqcn.as_deref(),
                )
            });
            let ty = match &param_rebind {
                Some(rebind) => super::analyze_with_scope_override(ea, value, ctx, rebind),
                None => ea.analyze_arg(value, ctx),
            };
            ea.callback_param_hints = None;
            super::consume_arg_assignment(value, ctx);
            if arg.unpack() && call.args.len() == 1 {
                sole_spread_ty = Some(ty.clone());
            }
            arg_types.push(if arg.unpack() {
                super::unpacked_arg_type(ea, &ty, arg.span)
            } else {
                ty
            });
        }

        let arg_spans: Vec<Span> = call.args.iter().map(|a| a.span).collect();

        if !obj_ty.is_mixed()
            && obj_ty.types.iter().all(is_non_object_atom)
            && !obj_ty.types.is_empty()
        {
            ea.emit(
                IssueKind::InvalidMethodCall {
                    method: method_name.to_string(),
                    ty: obj_ty.to_string(),
                },
                Severity::Error,
                span,
            );
            return Type::mixed();
        }

        // `mixed` already subsumes `null`, so a `mixed | null` receiver is just `mixed`.
        // Such unions arise un-normalized from type inference (e.g. a @template TValue
        // accessor declared @return TValue|null used unbound: TValue → mixed). Skip the
        // nullability diagnostic and let the MixedMethodCall path below own it.
        if obj_ty.contains(|t| matches!(t, mir_types::Atomic::TNull)) && !obj_ty.is_mixed() {
            if nullsafe {
                // ?-> is fine, just returns null on null receiver
            } else if obj_ty.is_single() {
                ea.emit(
                    IssueKind::NullMethodCall {
                        method: method_name.to_string(),
                    },
                    Severity::Error,
                    span,
                );
                return Type::mixed();
            } else {
                ea.emit(
                    IssueKind::PossiblyNullMethodCall {
                        method: method_name.to_string(),
                    },
                    Severity::Info,
                    span,
                );
            }
        }

        // Purity check: calling a method on a parameter in a @pure function
        // OR a @psalm-external-mutation-free method, for a receiver whose
        // type is unknowable (untyped/mixed parameter) — the callee can't
        // be resolved, so warn blanket rather than silently allow it.
        // That's exactly the common case for loosely-typed legacy code,
        // where this check has the most to catch. A resolvable receiver's
        // callee purity is checked precisely below instead, once the
        // method is actually resolved (see the mirrored check in
        // `resolve_method_return`) — narrowing this blanket check to the
        // unresolvable case avoids flagging a call to a provably
        // pure/mutation-free method. Previously only gated on
        // `is_in_pure_fn`, unlike the resolved-callee checks below which
        // also cover `is_in_external_mutation_free_method` for the same
        // param-receiver shape.
        if (ctx.is_in_pure_fn || ctx.is_in_external_mutation_free_method) && obj_ty.is_mixed() {
            if let ExprKind::Variable(recv_name) = &call.object.kind {
                let recv_stripped = recv_name.trim_start_matches('$');
                if ctx
                    .param_names
                    .contains(&mir_types::Name::from(recv_stripped))
                {
                    ea.emit(
                        IssueKind::ImpureMethodCall {
                            method: method_name.to_string(),
                        },
                        Severity::Warning,
                        span,
                    );
                }
            }
        }

        if obj_ty.is_mixed() {
            let builder_chain = crate::frameworks::laravel::is_model_builder_chain(
                &call.object,
                ctx,
                ea.db,
                &ea.file,
            );
            if builder_chain {
                check_receiver_sinks(
                    ea,
                    crate::frameworks::laravel::ELOQUENT_BUILDER,
                    &method_name_lower,
                    &call.object,
                    &call.args,
                    ctx,
                    span,
                );
            }
            // Don't report MixedMethodCall on template parameters, since they can be any type
            let is_only_template_params = obj_ty
                .types
                .iter()
                .all(|t| matches!(t, mir_types::Atomic::TTemplateParam { .. }));
            if !is_only_template_params {
                ea.emit(
                    IssueKind::MixedMethodCall {
                        method: method_name.to_string(),
                    },
                    Severity::Info,
                    span,
                );
            }
            if !builder_chain {
                crate::taint::check_untraced_call(ea, ctx, &call.args, span, |ea| {
                    (
                        crate::taint::untraced_method_call(ea.source, &call.object, method_name),
                        crate::taint::unknown_type_reason(ea, &call.object, ctx),
                    )
                });
            }
            // The receiver type is unknowable, so the callee can't be keyed to
            // a class — record a name-only fallback so find-references on any
            // `X::name` can still surface this call as a possible reference.
            ea.record_ref(
                Arc::from(format!(
                    "methname:{}",
                    crate::util::php_ident_lowercase(method_name)
                )),
                call.method.span,
            );
            // The unknown callee may take a local array's element by reference and write to it;
            // a property element isn't assumed written, so a readonly one isn't reported.
            for value in call.args.iter().filter_map(|a| a.value()) {
                let mut base = value;
                while let ExprKind::ArrayAccess(aa) = &base.kind {
                    base = &aa.array;
                }
                if matches!(base.kind, ExprKind::Variable(_)) {
                    super::write_byref_element(ea, ctx, value, Type::mixed());
                }
            }
            return Type::mixed();
        }

        let receiver = obj_ty.remove_null();
        // A test-double-style union (e.g. `Real|Mock` from a mocking library's
        // `prophesize()`-style helper) is only ever a `Real` instance in the
        // type system, never at runtime — the real value always satisfies the
        // magic-`__call` sibling. So a sibling atom's catch-all `__call`
        // suppresses UndefinedMethod on atoms that lack the method themselves.
        let has_call_magic = |fqcn: &str| {
            let resolved = crate::db::resolve_receiver_fqcn(ea.db, &ea.file, fqcn);
            let resolved: Arc<str> = Arc::from(resolved.as_str());
            crate::db::class_exists(ea.db, &resolved)
                && crate::db::has_method_in_chain(ea.db, &resolved, "__call")
        };
        let union_has_call_magic = receiver.types.iter().any(|atomic| match atomic {
            mir_types::Atomic::TNamedObject { fqcn, .. }
            | mir_types::Atomic::TSelf { fqcn }
            | mir_types::Atomic::TStaticObject { fqcn }
            | mir_types::Atomic::TParent { fqcn } => has_call_magic(fqcn),
            // Any member's `__call` answers the call on the whole intersection.
            mir_types::Atomic::TIntersection { parts } => parts
                .iter()
                .flat_map(|part| part.types.iter())
                .filter_map(|inner| inner.named_object_fqcn())
                .any(&has_call_magic),
            _ => false,
        });
        // Some union members declare the method, or are unknown classes that may: atoms
        // lacking it are only "possibly undefined", not certainly undefined.
        let union_declares_method = receiver.types.len() > 1
            && receiver.types.iter().any(|atomic| match atomic {
                mir_types::Atomic::TNamedObject { fqcn, .. }
                | mir_types::Atomic::TSelf { fqcn }
                | mir_types::Atomic::TStaticObject { fqcn }
                | mir_types::Atomic::TParent { fqcn } => {
                    let resolved: Arc<str> =
                        Arc::from(crate::db::resolve_receiver_fqcn(ea.db, &ea.file, fqcn).as_str());
                    crate::db::has_method_in_chain(ea.db, &resolved, method_name)
                        || !crate::db::class_exists(ea.db, &resolved)
                }
                _ => false,
            });
        if let Some(reason) = unresolved_receiver_reason(ea, &receiver, method_name) {
            crate::taint::check_untraced_call(ea, ctx, &call.args, span, |ea| {
                (
                    crate::taint::untraced_method_call(ea.source, &call.object, method_name),
                    reason,
                )
            });
        }
        let mut result = Type::empty();
        // Declaring class of the resolved method, threaded out of
        // `resolve_method_return` so the symbol-recording loop below does not
        // have to walk the ancestor chain a second time. Only the
        // `TNamedObject` and `TIntersection` branches feed it — the recording
        // loop matches those atomics only.
        let mut declaring = None;
        // `@psalm-self-out` per-atomic accumulator: a union receiver (e.g.
        // `A|B`) must keep every branch that doesn't declare self-out
        // unchanged, and union in the substituted type for every branch that
        // does — not just overwrite the receiver with whichever atomic
        // happened to be processed last.
        let mut self_out_union = Type::empty();
        let mut self_out_used = false;

        // Per-atom "method accepts this positional arg count" (None: unresolved
        // or not applicable). An atom that rejects the count is trusted to be
        // a sibling-only mismatch when another atom accepts it.
        let arity_fits: Vec<Option<bool>> = if receiver.types.len() > 1 {
            receiver
                .types
                .iter()
                .map(|atomic| {
                    let mir_types::Atomic::TNamedObject { fqcn, .. } = atomic else {
                        return None;
                    };
                    positional_arity_fits(ea, call, fqcn, method_name)
                })
                .collect()
        } else {
            Vec::new()
        };

        for (atom_idx, atomic) in receiver.types.iter().enumerate() {
            match atomic {
                mir_types::Atomic::TNamedObject {
                    fqcn,
                    type_params: receiver_type_params,
                } => {
                    let sibling_accepts_arity = arity_fits.get(atom_idx) == Some(&Some(false))
                        && arity_fits.contains(&Some(true));
                    let fqcn_resolved = crate::db::resolve_receiver_fqcn(ea.db, &ea.file, fqcn);
                    let fqcn = &std::sync::Arc::from(fqcn_resolved.as_str());
                    let mut this_self_out = None;
                    let method_return = resolve_method_return(
                        ea,
                        ctx,
                        call,
                        span,
                        method_name,
                        fqcn,
                        &receiver_type_params[..],
                        &arg_types,
                        &arg_spans,
                        sole_spread_ty.clone(),
                        &mut declaring,
                        &mut this_self_out,
                        None,
                        union_has_call_magic || sibling_accepts_arity,
                        union_declares_method,
                    );
                    let service = crate::frameworks::container::service_type(
                        ea.db,
                        fqcn,
                        method_name,
                        &arg_types,
                        &method_return,
                    );
                    let method_return = match service {
                        Some(ty) => ty,
                        None if method_return.is_mixed() => {
                            crate::frameworks::laravel::local_scope_return(
                                ea.db,
                                fqcn,
                                receiver_type_params,
                                method_name,
                            )
                            .unwrap_or(method_return)
                        }
                        None => method_return,
                    };
                    result.falsy_stripped |= method_return.falsy_stripped;
                    result.merge_with(&method_return);
                    match this_self_out {
                        Some(ty) => {
                            self_out_used = true;
                            self_out_union.merge_with(&ty);
                        }
                        None => self_out_union.merge_with(&Type::single(atomic.clone())),
                    }
                    // Fallback for unresolvable calls (__call, unknown methods):
                    // key the symbol on the receiver type itself.
                    if declaring.is_none() {
                        declaring = Some(fqcn.clone());
                    }
                }
                mir_types::Atomic::TSelf { fqcn }
                | mir_types::Atomic::TStaticObject { fqcn }
                | mir_types::Atomic::TParent { fqcn } => {
                    let fqcn_resolved = crate::db::resolve_receiver_fqcn(ea.db, &ea.file, fqcn);
                    let fqcn = &std::sync::Arc::from(fqcn_resolved.as_str());
                    let mut this_self_out = None;
                    result.merge_with(&resolve_method_return(
                        ea,
                        ctx,
                        call,
                        span,
                        method_name,
                        fqcn,
                        &[],
                        &arg_types,
                        &arg_spans,
                        sole_spread_ty.clone(),
                        &mut None,
                        &mut this_self_out,
                        None,
                        union_has_call_magic,
                        union_declares_method,
                    ));
                    match this_self_out {
                        Some(ty) => {
                            self_out_used = true;
                            self_out_union.merge_with(&ty);
                        }
                        None => self_out_union.merge_with(&Type::single(atomic.clone())),
                    }
                }
                mir_types::Atomic::TIntersection { parts } => {
                    let mut intersection_result = Type::empty();
                    let mut found_method = false;
                    let mut this_self_out = None;
                    let full_receiver_ty = Type::single(atomic.clone());
                    let db = ea.db;
                    let named_parts: Vec<_> = parts
                        .iter()
                        .flat_map(|part| part.types.iter())
                        .filter_map(|a| match a {
                            mir_types::Atomic::TNamedObject { fqcn, type_params } => {
                                let resolved = crate::db::resolve_receiver_fqcn(db, &ea.file, fqcn);
                                Some((Arc::<str>::from(resolved.as_str()), type_params))
                            }
                            _ => None,
                        })
                        .collect();
                    // A part's real method is the implementation; another part's
                    // `@method` only documents magic this object doesn't need.
                    let declares_real = |fqcn: &str| {
                        crate::db::find_method_in_chain(
                            db,
                            crate::db::Fqcn::from_str(db, fqcn),
                            method_name,
                        )
                        .is_some_and(|(_, m)| !m.is_virtual)
                    };
                    let any_real = named_parts.iter().any(|(fqcn, _)| declares_real(fqcn));
                    for (resolved_arc, receiver_type_params) in &named_parts {
                        if crate::db::has_method_in_chain(ea.db, resolved_arc, method_name)
                            && (!any_real || declares_real(resolved_arc))
                        {
                            found_method = true;
                            let mut part_declaring = None;
                            intersection_result.merge_with(&resolve_method_return(
                                ea,
                                ctx,
                                call,
                                span,
                                method_name,
                                resolved_arc,
                                &receiver_type_params[..],
                                &arg_types,
                                &arg_spans,
                                sole_spread_ty.clone(),
                                &mut part_declaring,
                                &mut this_self_out,
                                Some(&full_receiver_ty),
                                union_has_call_magic,
                                false,
                            ));
                            if declaring.is_none() {
                                declaring = part_declaring;
                            }
                        }
                    }
                    if found_method {
                        result.merge_with(&intersection_result);
                    } else if union_has_call_magic
                        || !intersection_lacks_method(ea, ctx, call, &parts[..], method_name)
                    {
                        result.add_type(mir_types::Atomic::TMixed);
                    } else {
                        ea.emit(
                            IssueKind::UndefinedMethod {
                                class: atomic.to_string(),
                                method: method_name.to_string(),
                            },
                            Severity::Error,
                            span,
                        );
                        result.add_type(mir_types::Atomic::TMixed);
                    }
                    // Same atomic-level granularity as the TNamedObject arm
                    // above: if self-out fired for the declaring part, the
                    // WHOLE intersection atomic is replaced by the self-out
                    // type, not merged part-by-part.
                    match this_self_out {
                        Some(ty) => {
                            self_out_used = true;
                            self_out_union.merge_with(&ty);
                        }
                        None => self_out_union.merge_with(&Type::single(atomic.clone())),
                    }
                }
                mir_types::Atomic::TObject
                | mir_types::Atomic::TObjectShape { .. }
                | mir_types::Atomic::TTemplateParam { .. } => {
                    result.add_type(mir_types::Atomic::TMixed);
                    self_out_union.merge_with(&Type::single(atomic.clone()));
                }
                mir_types::Atomic::TClosure { data } => {
                    let method_name_lower = crate::util::php_ident_lowercase(method_name);
                    match method_name_lower.as_str() {
                        "bindto" => {
                            // bindTo($newThis, $newScope = 'static'): ?Closure
                            // Preserve the closure's params and return_type, update this_type
                            let new_this = arg_types.first().cloned().unwrap_or_else(Type::null);
                            let this_type = {
                                let non_null = new_this.remove_null();
                                if non_null.is_empty() {
                                    None
                                } else {
                                    Some(non_null)
                                }
                            };
                            let mut bound = Type::single(mir_types::Atomic::TClosure {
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
                            bound.add_type(mir_types::Atomic::TNull);
                            result.merge_with(&bound);
                        }
                        "call" => {
                            // call($newThis, ...$args): mixed
                            // Immediately invokes the closure, returns its return_type (not nullable)
                            result.merge_with(&data.return_type);
                        }
                        _ => {
                            // Other methods (e.g. __invoke) dispatch through the Closure stub
                            let closure_fqcn: Arc<str> = Arc::from("Closure");
                            result.merge_with(&resolve_method_return(
                                ea,
                                ctx,
                                call,
                                span,
                                method_name,
                                &closure_fqcn,
                                &[],
                                &arg_types,
                                &arg_spans,
                                sole_spread_ty.clone(),
                                &mut None,
                                &mut None,
                                None,
                                union_has_call_magic,
                                false,
                            ));
                        }
                    }
                    self_out_union.merge_with(&Type::single(atomic.clone()));
                }
                _ => {
                    result.add_type(mir_types::Atomic::TMixed);
                    self_out_union.merge_with(&Type::single(atomic.clone()));
                }
            }
        }

        super::ARG_TYPES_BUF.with(|b| {
            let mut g = b.borrow_mut();
            if g.as_ref().map_or(0, |v| v.capacity()) < arg_types.capacity() {
                *g = Some(arg_types);
            }
        });

        if nullsafe && obj_ty.is_nullable() {
            result.add_type(mir_types::Atomic::TNull);
        }

        // Write the merged self-out union once, after every atomic has had a
        // chance to contribute — not per-atomic — so a partially-self-out'd
        // union receiver (e.g. `A|B` where only A declares self-out) keeps
        // the untouched branch instead of collapsing to the last one visited.
        if self_out_used {
            if nullsafe && obj_ty.is_nullable() {
                // `$x?->touch()` never ran the call at all when $x was null,
                // so $x is still possibly null afterward.
                self_out_union.add_type(mir_types::Atomic::TNull);
            }
            if let ExprKind::Variable(recv_name) = &call.object.kind {
                ctx.set_var(recv_name.trim_start_matches('$'), self_out_union);
            } else if let Some((obj_var, prop)) = extract_any_prop_access(&call.object) {
                // `extract_any_prop_access` also matches a nullsafe (`?->`)
                // receiver chain (`$h?->factory->prepare()`), unlike the
                // plain-`->`-only `extract_prop_access`.
                ctx.set_prop_refined(&obj_var, &prop, self_out_union);
            } else if let Some((obj_key, prop)) =
                crate::narrowing::extract_chained_prop_access(&call.object)
            {
                // `$this->a->b->touch()` — a chained (2+ hop) property
                // receiver. `extract_any_prop_access` only matches a
                // bare-variable object, so this fell through entirely
                // before; see `extract_chained_prop_access`'s own doc
                // comment for the synthetic-key encoding.
                ctx.set_prop_refined(&obj_key, &prop, self_out_union);
            } else if let Some((static_fqcn, prop)) =
                crate::narrowing::extract_static_prop_access(&call.object, ctx, ea.db, &ea.file)
            {
                ctx.set_prop_refined(&static_fqcn, &prop, self_out_union);
            }
        }

        let final_ty = if result.is_empty() {
            Type::mixed()
        } else {
            result
        };

        for atomic in &obj_ty.types {
            if let mir_types::Atomic::TNamedObject { .. }
            | mir_types::Atomic::TIntersection { .. } = atomic
            {
                // The declaring class (via the inheritance chain) was threaded
                // out of `resolve_method_return` above so that symbol_at →
                // to_symbol() → references_to uses the same key as record_ref,
                // which also keys by owner_fqcn — without walking the chain a
                // second time.
                let Some(declaring_class) = declaring.take() else {
                    // Receiver names a class we couldn't resolve the method on
                    // (unknown class, undeclared method) — keep a name-only
                    // fallback so find-references can surface the call.
                    ea.record_ref(
                        Arc::from(format!(
                            "methname:{}",
                            crate::util::php_ident_lowercase(method_name)
                        )),
                        call.method.span,
                    );
                    break;
                };
                ea.record_symbol_with_expr_span(
                    call.method.span,
                    span,
                    ReferenceKind::MethodCall {
                        class: declaring_class,
                        method: Arc::from(method_name),
                    },
                    final_ty.clone(),
                );
                break;
            }
        }
        final_ty
    }
}

fn record_trait_alias_origin_method_ref(
    ea: &mut ExpressionAnalyzer<'_>,
    fqcn: &Arc<str>,
    alias_lower: &str,
    span: Span,
) {
    let here = crate::db::Fqcn::from_str(ea.db, fqcn.as_ref());
    let Some(crate::db::ClassLike::Class(cls)) = crate::db::find_class_like(ea.db, here) else {
        return;
    };
    let Some((trait_name, orig_method, _, _)) = cls.trait_aliases.get(alias_lower) else {
        return;
    };
    let candidates: Vec<Arc<str>> = trait_name
        .as_ref()
        .map(|t| vec![t.clone()])
        .unwrap_or_else(|| cls.traits.clone());
    for trait_fqcn in candidates {
        let here = crate::db::Fqcn::from_str(ea.db, trait_fqcn.as_ref());
        if crate::db::find_method_in_class(ea.db, here, orig_method).is_none() {
            continue;
        }
        ea.record_ref(
            Arc::from(format!("meth:{}::{}", trait_fqcn, orig_method)),
            span,
        );
    }
}

/// Resolves method return type for a known receiver FQCN, shared between the
/// `TNamedObject` and `TSelf`/`TStaticObject`/`TParent` branches.
///
/// `declaring_class` is set (first resolution wins) to the FQCN of the class
/// that declares the method — reused by the caller for symbol recording so
/// the ancestor chain is only walked once.
///
/// `self_out_out`, if the resolved method declares `@psalm-self-out`, is set
/// to the substituted self-out type for this one atomic — the caller is
/// responsible for merging every atomic's contribution into the receiver's
/// final retyped union (a single atomic's resolution must not unilaterally
/// overwrite a union receiver's other branches).
///
/// `sibling_has_call_magic` suppresses UndefinedMethod, and (via
/// `arity_unknown`) TooFewArguments/TooManyArguments, when a DIFFERENT atom
/// in the same union receiver has a catch-all `__call` — a real|test-double
/// union is never actually the "real" atom at runtime.
#[allow(clippy::too_many_arguments)]
fn resolve_method_return<'a>(
    ea: &mut ExpressionAnalyzer<'a>,
    ctx: &mut FlowState,
    call: &MethodCallExpr,
    span: Span,
    method_name: &str,
    fqcn: &Arc<str>,
    receiver_type_params: &[Type],
    arg_types: &[Type],
    arg_spans: &[Span],
    sole_spread_ty: Option<Type>,
    declaring_class: &mut Option<Arc<str>>,
    self_out_out: &mut Option<Type>,
    full_receiver: Option<&Type>,
    sibling_has_call_magic: bool,
    sibling_declares_method: bool,
) -> Type {
    let method_name_lower = crate::util::php_ident_lowercase(method_name);
    let resolved = resolve_method_from_db(ea.db, fqcn, &method_name_lower);

    if let Some(resolved) = resolved {
        if declaring_class.is_none() {
            *declaring_class = Some(resolved.owner_fqcn.clone());
        }
        ea.record_ref(
            Arc::from(format!(
                "meth:{}::{}",
                resolved.owner_fqcn,
                crate::util::php_ident_lowercase(&resolved.name)
            )),
            call.method.span,
        );
        record_trait_alias_origin_method_ref(ea, fqcn, &method_name_lower, call.method.span);
        ea.check_no_discard(
            resolved.no_discard.as_deref(),
            || format!("method {}::{}", resolved.owner_fqcn, resolved.name),
            span,
        );
        if let Some(msg) = resolved.deprecated.clone() {
            ea.emit(
                IssueKind::DeprecatedMethod {
                    class: fqcn.to_string(),
                    method: method_name.to_string(),
                    message: Some(msg).filter(|m| !m.is_empty()),
                },
                Severity::Info,
                span,
            );
        }
        if method_name != resolved.name.as_ref()
            && method_name.eq_ignore_ascii_case(resolved.name.as_ref())
        {
            ea.emit(
                IssueKind::WrongCaseMethod {
                    class: fqcn.to_string(),
                    used: method_name.to_string(),
                    canonical: resolved.name.to_string(),
                },
                Severity::Info,
                call.method.span,
            );
        }
        // Immutability check: calling a non-mutation-free instance method on $this
        // inside a @psalm-immutable class or @psalm-mutation-free method is forbidden
        // because it may indirectly mutate object state. Methods of an immutable
        // class are themselves checked as mutation-free.
        if ctx.is_in_immutable_method
            && !resolved.is_mutation_free
            && !resolved.is_pure
            && !resolved.is_static
            && crate::expr::root_receiver_var(&call.object)
                .is_some_and(|n| n.trim_start_matches('$') == "this")
            && !(method_name.eq_ignore_ascii_case("__construct")
                && is_this_reinitialization(call, ctx))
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
        // External-mutation-free check: calling a method that can mutate its receiver
        // (`$this` inside the callee) on a parameter is forbidden in a
        // @psalm-external-mutation-free method — it would indirectly mutate the
        // argument. Only @pure and @mutation-free callees are safe because they
        // guarantee not to mutate their own `$this`.
        // Methods of an immutable class are checked as mutation-free, so they are safe on any receiver.
        let immutable_class_member = !resolved.is_static
            && crate::db::method_is_immutable_class_member(
                ea.db,
                &resolved.owner_fqcn,
                &resolved.name,
            );
        if ctx.is_in_external_mutation_free_method
            && !resolved.is_pure
            && !resolved.is_mutation_free
            && !resolved.is_static
            && !immutable_class_member
        {
            if let Some(recv_name) = crate::expr::root_receiver_var(&call.object) {
                let recv_stripped = recv_name.trim_start_matches('$');
                if recv_stripped != "this"
                    && ctx
                        .param_names
                        .contains(&mir_types::Name::from(recv_stripped))
                {
                    ea.emit(
                        IssueKind::ImpureMethodCall {
                            method: method_name.to_string(),
                        },
                        Severity::Warning,
                        span,
                    );
                }
            }
        }
        // Purity check: calling a non-pure/non-mutation-free method on a
        // parameter inside a @pure function may have side effects or
        // indirectly mutate the argument. Mirrors the blanket,
        // resolution-agnostic check above (for unresolvable/mixed
        // receivers) but only fires here once the callee's own purity is
        // known, so a call to a provably pure/mutation-free method on a
        // resolvable receiver isn't flagged.
        if ctx.is_in_pure_fn
            && !resolved.is_pure
            && !resolved.is_mutation_free
            && !resolved.is_static
            && !immutable_class_member
        {
            if let Some(recv_name) = crate::expr::root_receiver_var(&call.object) {
                let recv_stripped = recv_name.trim_start_matches('$');
                if recv_stripped != "this"
                    && ctx
                        .param_names
                        .contains(&mir_types::Name::from(recv_stripped))
                {
                    ea.emit(
                        IssueKind::ImpureMethodCall {
                            method: method_name.to_string(),
                        },
                        Severity::Warning,
                        span,
                    );
                }
            }
        }
        // Same "argument passed into a not-provably-safe callee" check as
        // `new X(...)` (expr/objects.rs), free-function calls
        // (call/function.rs), and static calls (call/static_call.rs) — a
        // plain, by-value argument reachable from `$this`/a parameter can
        // still be stored/mutated by a callee that isn't provably pure, even
        // though the RECEIVER checks above only cover the call's own object.
        if (ctx.is_in_immutable_method || ctx.is_in_external_mutation_free_method)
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
        if resolved.is_internal || resolved.internal_scope.is_some() {
            let calling_ns = ea.db.file_namespace(&ea.file);
            let outside = match resolved.internal_scope.as_deref() {
                Some(scope) => !namespace_within(calling_ns.as_deref(), scope),
                None => {
                    namespace_root(calling_ns.as_deref())
                        != namespace_root(extract_namespace(&resolved.owner_fqcn))
                }
            };
            // Calling an @internal method on $this (self-call or inherited) is allowed —
            // trait methods become part of the using class, and child classes may call
            // parent/trait @internal methods that are part of their own API.
            let is_self_call = ctx
                .self_fqcn
                .as_deref()
                .map(|s| s.eq_ignore_ascii_case(fqcn.as_ref()))
                .unwrap_or(false);
            if outside && !is_self_call {
                ea.emit(
                    IssueKind::InternalMethod {
                        class: fqcn.to_string(),
                        method: method_name.to_string(),
                    },
                    Severity::Warning,
                    span,
                );
            }
        }
        // An inherited method that implements a trait's abstract one is what runs.
        let implementing = resolved
            .is_abstract
            .then(|| crate::db::class_kind(ea.db, &resolved.owner_fqcn))
            .flatten()
            .filter(|k| k.is_trait)
            .and_then(|_| crate::db::find_class_like(ea.db, crate::db::Fqcn::from_str(ea.db, fqcn)))
            .and_then(|class| {
                crate::db::find_method_respecting_precedence(
                    ea.db,
                    crate::db::Fqcn::from_str(ea.db, class.parent()?),
                    method_name,
                )
            })
            .filter(|(_, m)| !m.is_abstract);
        let (visibility, owner) = match &implementing {
            Some((owner, m)) => (m.visibility, owner),
            None => (resolved.visibility, &resolved.owner_fqcn),
        };
        check_method_visibility(ea, visibility, owner, &resolved.name, ctx, span);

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
        // `effective_arg_types`/`effective_arg_spans` are kept distinct from
        // the `arg_types`/`arg_spans` parameters (rather than shadowing them)
        // because those are still used below in their original, unexpanded
        // form for plugin hooks and conditional-return resolution, which key
        // off the original per-argument positions.
        let mut effective_arg_types = arg_types.to_vec();
        let mut effective_arg_spans = arg_spans.to_vec();
        let mut has_spread = call.args.iter().any(|a| a.unpack());
        // A sole spread arg over a literal, sequentially-keyed shape can be
        // expanded into one binding per element so each parameter (and
        // template-binding inference below) is checked individually instead
        // of only the first (see expand_sole_spread_arg) — mirrors
        // static_call.rs/function.rs, which already do this for their own
        // call forms. `arity_unknown` stays true even after expansion — PHP
        // allows extra/spread positional args, so a concretely-known count
        // still shouldn't trigger TooFew/TooManyArguments.
        //
        // A sibling atom's catch-all `__call` also forces `arity_unknown`:
        // the real runtime value may actually be that sibling (test-double
        // idiom), which never enforces this atom's own arity at all — so a
        // mismatch here can't be trusted as a genuine error, same reasoning
        // `union_has_call_magic` already applies to UndefinedMethod above.
        let mut arity_unknown = has_spread || sibling_has_call_magic;
        if let Some(expanded) = sole_spread_ty.and_then(|t| expand_sole_spread_arg(&t)) {
            effective_arg_spans =
                distinct_spans_for_expansion(effective_arg_spans[0], expanded.len());
            arg_names = expanded
                .iter()
                .map(|(name, _)| name.as_ref().map(|n| n.to_string()))
                .collect();
            arg_can_be_byref = vec![false; expanded.len()];
            effective_arg_types = expanded.into_iter().map(|(_, ty)| ty).collect();
            has_spread = false;
            arity_unknown = true;
        }
        // The resolved method has no concrete body of its own (an `abstract`
        // method, or any interface method — interfaces never carry a body) —
        // whatever object this receiver actually holds at runtime is some
        // OTHER concrete (sub)class providing the real implementation, and
        // PHP's override-compatibility rules let that override freely ADD
        // extra optional params beyond this signature. Only TooMany is
        // suppressed: an override can never REQUIRE more params than an
        // abstract/interface method declares, so the required-param count is
        // still a reliable floor.
        let too_many_arity_unknown = resolved.is_abstract
            || crate::db::class_kind(ea.db, &resolved.owner_fqcn).is_some_and(|k| k.is_interface);
        // Build class-level template bindings before arg-checking so we can substitute
        // template params (e.g. T → int from Box<int>) into param types. A plain
        // subclass that doesn't redeclare `@template` (`class IntBox extends
        // Box {}`) still carries `receiver_type_params` positioned against
        // Box's own template list (see `infer_new_type_params`), so binding
        // must walk up to that same ancestor instead of finding zero
        // templates on `fqcn` itself and discarding every bound type param.
        let class_tps = crate::db::class_template_params(ea.db, fqcn)
            .map(|tps| tps.to_vec())
            .unwrap_or_default();
        let mut bindings = receiver_class_bindings(
            ea.db,
            fqcn,
            receiver_type_params,
            &class_tps,
            &resolved.template_scope,
        );

        // Check class-level `@template T of Bound` here too, not only at
        // `new Box(...)`: a receiver typed `Box<NotAnimal>` by annotation never
        // passes through a constructor, whether or not the called method
        // declares its own template params.
        for (name, inferred, bound) in check_template_bounds_with_inheritance(
            ea.db,
            &bindings,
            &class_tps,
            &Default::default(),
            Some(fqcn.as_ref()),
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

        // Substitute class bindings into param types so argument checking resolves T → int etc.
        // A method-level `@template T` SHADOWS a same-named class template: its
        // occurrences in param types must stay unbound here so `check_args` can
        // infer them from the arguments instead (e.g. ReflectionClass<Foo> with
        // `getAttributes(class-string<T>|null $name)` redeclaring T).
        let mut param_bindings = bindings.clone();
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
                    out_ty: mir_codebase::wrap_param_type(
                        p.out_ty
                            .as_ref()
                            .map(|t| t.substitute_templates(&param_bindings)),
                    ),
                    ..p.clone()
                })
                .collect();
            &substituted_params
        };

        // Nothing can be written through a `covariant X` or `*` type argument.
        let projected: Vec<&str> = class_tps
            .iter()
            .zip(receiver_type_params)
            .filter(|(tp, arg)| {
                matches!(
                    crate::subtype::call_site_variance(arg),
                    Some((mir_types::Variance::Covariant, _))
                ) && param_bindings.contains_key(&Name::from(tp.name.as_ref()))
            })
            .map(|(tp, _)| tp.name.as_ref())
            .collect();
        if !projected.is_empty() && !has_spread && arg_names.iter().all(Option::is_none) {
            for (i, p) in resolved.params.iter().enumerate() {
                let takes_projected = p.ty.as_ref().is_some_and(|t| {
                    t.contains(|a| {
                        matches!(a, mir_types::Atomic::TTemplateParam { name, .. }
                            if projected.contains(&name.as_str()))
                    })
                });
                if let (true, Some(arg_ty), Some(arg_span)) = (
                    takes_projected,
                    effective_arg_types.get(i),
                    effective_arg_spans.get(i),
                ) {
                    ea.emit(
                        IssueKind::InvalidArgument {
                            param: p.name.to_string(),
                            fn_name: method_name.to_string(),
                            expected: "never".to_string(),
                            actual: arg_ty.to_string(),
                        },
                        Severity::Error,
                        *arg_span,
                    );
                }
            }
        }

        // `__call` takes its arguments as an array, so a `@method` call never throws a TypeError.
        let strict_types = ea.strict_types;
        ea.strict_types &= !resolved.is_virtual;
        check_args(
            ea,
            CheckArgsParams {
                fn_name: method_name,
                params: effective_params,
                arg_types: &effective_arg_types,
                arg_spans: &effective_arg_spans,
                arg_names: &arg_names,
                arg_can_be_byref: &arg_can_be_byref,
                call_span: span,
                has_spread,
                arity_unknown,
                too_many_arity_unknown,
                template_params: &resolved.template_params,
                no_named_arguments: resolved.no_named_arguments,
                ctx,
                args: &call.args,
            },
        );
        ea.strict_types = strict_types;

        // A call we can't prove pure/mutation-free may reassign the
        // receiver's own properties from inside the callee (its `$this` IS
        // this receiver), staling any narrowing recorded before the call —
        // e.g. `$this->user = $u; $this->reset(); $this->user->getId();`
        // must not still see `$this->user` as non-null after `reset()`.
        let memoizable_result = crate::narrowing::call_result_is_memoizable(&resolved, ea.db);
        if !resolved.is_static
            && !resolved.is_pure
            && !resolved.is_mutation_free
            && !resolved.inferred_mutation_free
            && !crate::db::method_is_immutable_class_member(
                ea.db,
                resolved.owner_fqcn.as_ref(),
                resolved.name.as_ref(),
            )
        {
            if let ExprKind::Variable(recv_name) = &call.object.kind {
                let memoized = (call.args.is_empty() && ea.db.memoize_method_call_results())
                    .then(|| crate::narrowing::method_call_key(method_name));
                if let Some(writes) = &resolved.inferred_this_writes {
                    ctx.invalidate_written_props(recv_name, writes, memoized.as_deref());
                } else if let Some(own_key) = &memoized {
                    ctx.invalidate_prop_refined_receiver_keeping_call(recv_name, own_key);
                } else {
                    ctx.invalidate_prop_refined_receiver(recv_name);
                }
            } else if matches!(
                call.object.kind,
                ExprKind::PropertyAccess(_) | ExprKind::NullsafePropertyAccess(_)
            ) {
                if let Some(recv_key) = crate::narrowing::chained_prop_receiver_key(&call.object) {
                    ctx.invalidate_prop_refined_receiver(&recv_key);
                }
            }
        }
        // Similarly, an object passed as an argument to a call that isn't
        // proven pure/external-mutation-free may have its own properties
        // reassigned inside the callee, regardless of which object receives
        // the call itself (e.g. `$this->save($logger)` mutating `$logger`).
        if !resolved.is_pure && !resolved.is_external_mutation_free {
            for arg in call.args.iter() {
                if let Some(ExprKind::Variable(name)) = arg.value().map(|v| &v.kind) {
                    ctx.invalidate_prop_refined_receiver(name);
                }
            }
        }

        crate::security::check_gadget_pivot(ea, &call.object, ctx, span);
        crate::taint::check_call_sinks(
            ea,
            ctx,
            &resolved.params,
            &call.args,
            arg_types,
            Some(&call.object),
            &resolved.taint_sink_params,
            |db, file| crate::db::method_param_sinks(db, file, fqcn, &method_name_lower),
            span,
        );
        if let Some(rules) = crate::taint::laravel_validation_rules(
            &call.object,
            &call.method,
            &call.args,
            ctx,
            ea.db,
            &ea.file,
        ) {
            crate::taint::record_validated_input(ctx, rules);
        }
        if matches!(method_name_lower.as_str(), "validate" | "validated")
            && !ctx.pending_validation.is_empty()
            && crate::taint::is_laravel_validator(ea.db, fqcn)
        {
            crate::taint::accept_pending_validation(ctx);
        }
        crate::taint::check_method_template_render(
            ea,
            fqcn,
            &method_name_lower,
            &call.object,
            &call.args,
            ctx,
            span,
        );
        if let Some((location, key)) =
            crate::taint_guard::this_method(&call.object, &call.method, ctx, ea.db)
        {
            crate::taint_guard::apply_asserting_helper(
                ctx,
                || Some(location),
                key,
                &call.args,
                ea.db,
                &ea.file,
            );
        }

        check_receiver_sinks(
            ea,
            fqcn.as_ref(),
            &method_name_lower,
            &call.object,
            &call.args,
            ctx,
            span,
        );

        if let Some(filter) =
            crate::taint::mongo_filter_arg(ea.db, fqcn.as_ref(), &method_name_lower, &call.args)
        {
            crate::taint::check_mongo_filter(ea, filter, ctx, span);
        }
        crate::security::check_like_parameter(
            ea,
            fqcn.as_ref(),
            &method_name_lower,
            &call.args,
            ctx,
            span,
        );
        if let Some(url) = crate::security::client_request_url(
            ea.db,
            fqcn.as_ref(),
            &method_name_lower,
            &call.args,
        ) {
            crate::security::check_outgoing_host(ea, url, ctx, span);
        }
        let returns_generic_static = super::args::has_generic_static(&resolved.return_ty_raw);
        let returns_this = matches!(
            resolved.return_ty_raw.types.as_slice(),
            [mir_types::Atomic::TStaticObject { .. }]
        );
        let ret_raw = match full_receiver.and_then(|full| full.types.first()) {
            Some(full) => super::args::substitute_static_in_return_as(
                ea.db,
                resolved.return_ty_raw,
                fqcn,
                receiver_type_params,
                full,
            ),
            None => substitute_static_in_return(
                ea.db,
                resolved.return_ty_raw,
                fqcn,
                receiver_type_params,
            ),
        };

        if !resolved.template_params.is_empty() {
            let (method_bindings, unchecked) = infer_template_bindings(
                ea.db,
                &resolved.template_params,
                effective_params,
                &effective_arg_types,
                &arg_names,
                Some(resolved.owner_fqcn.as_ref()),
            );
            // Only warn about template shadowing when the declaring class lives
            // in the file under analysis — a shadow inside a stub or vendor
            // class is the library's concern, not this call site's.
            let declared_here = crate::db::class_like_decl_file(
                ea.db,
                crate::db::Fqcn::from_str(ea.db, resolved.owner_fqcn.as_ref()),
            )
            .is_some_and(|f| f.as_ref() == ea.file.as_ref());
            if declared_here {
                for key in method_bindings.keys() {
                    if bindings.contains_key(key) {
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
            bindings.extend(method_bindings);
            for (name, inferred, bound) in check_template_bounds_with_inheritance(
                ea.db,
                &bindings,
                &resolved.template_params,
                &unchecked,
                Some(fqcn.as_ref()),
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
        }

        // `@if-this-is X<Y>`: the method may only be called when the receiver
        // satisfies the constraint. We can only judge this when the receiver's
        // type arguments are known — an unparameterized receiver (e.g.
        // `new Foo()` with no `@var`) carries nothing to contradict. Checked
        // here (after `bindings` includes this call's own inferred method-
        // level template bindings, not right at method resolution) so a
        // constraint referencing the METHOD's own `@template` (`@if-this-is
        // Box<U>` where `U` is this call's own template, inferred from an
        // argument) is substituted before the comparison — otherwise `U`
        // stays a bare, never-excluded template atom and the check can never
        // fail for its own template params (it already worked correctly for
        // a constraint referencing only the CLASS's template, since that's
        // already resolved into `receiver_type_params` by this point).
        if let Some(original_constraint) = resolved.if_this_is.clone() {
            let constraint = original_constraint.substitute_templates(&bindings);
            let constraint_has_params = constraint.types.iter().any(|a| {
                matches!(a, mir_types::Atomic::TNamedObject { type_params, .. } if !type_params.is_empty())
            });
            // Receiver type args that are still unresolved template vars (e.g.
            // a call on `$this` inside the generic class body) carry no concrete
            // instantiation to judge against — skip rather than risk a false
            // mismatch.
            let receiver_has_unresolved_template = receiver_type_params.iter().any(|t| {
                t.types
                    .iter()
                    .any(|a| matches!(a, mir_types::Atomic::TTemplateParam { .. }))
            });
            if !receiver_has_unresolved_template
                && (!receiver_type_params.is_empty() || !constraint_has_params)
            {
                // For an intersection-typed receiver, `full_receiver` carries
                // every part (`Foo&HasBar`), not just the one part that
                // declares the called method — checking only the bare
                // declaring atom against a constraint naming a SIBLING part
                // (`@if-this-is HasBar` on a method declared in `Foo`) would
                // false-positive since `Foo` alone doesn't implement
                // `HasBar`, even though the actual receiver does via the
                // intersection.
                let receiver = full_receiver.cloned().unwrap_or_else(|| {
                    Type::single(mir_types::Atomic::TNamedObject {
                        fqcn: Name::new(fqcn.as_ref()),
                        type_params: receiver_type_params.to_vec().into(),
                    })
                });
                if !crate::subtype::is_subtype(ea.db, &receiver, &constraint) {
                    ea.emit(
                        IssueKind::IfThisIsMismatch {
                            class: fqcn.to_string(),
                            method: method_name.to_string(),
                            // The message displays the ORIGINAL, unsubstituted
                            // constraint (`Box<U>`, not `Box<mixed>`) — a
                            // method template with no way to be inferred
                            // (never appears in a real @param) substitutes to
                            // `mixed`, which renders as if the generic were
                            // entirely absent (`Box`) instead of keeping the
                            // more informative raw template name. Only the
                            // actual subtype CHECK needs the substituted form.
                            expected: format!("{original_constraint}"),
                            actual: format!("{receiver}"),
                        },
                        Severity::Info,
                        span,
                    );
                }
            }
        }

        // Check inter-procedural throws: if callee declares @throws, check if caller covers them.
        // Unchecked exceptions (RuntimeException / LogicException descendants) are skipped by
        // PHP convention — see [`is_unchecked_exception`].
        let guarded_by_reflection_throws_guard =
            extract_expr_guard_key(&call.object, ctx, ea.db, &ea.file)
                .map(|key| {
                    ctx.reflection_throws_guards.contains(&(
                        key,
                        Arc::from(crate::util::php_ident_lowercase(method_name)),
                    ))
                })
                .unwrap_or(false);
        if !guarded_by_reflection_throws_guard {
            super::check_callee_throws(ea, ctx, &resolved.throws, span, false);
        }
        super::check_immediately_invoked_closure_throws(
            ea,
            ctx,
            &resolved.params,
            &resolved.immediately_invoked_params,
            &call.args,
            span,
        );

        // Write @param-out types back to caller variables for by-ref params.
        // Substitute the full `bindings` map — the receiver's own bound class
        // template (e.g. Box<int>'s T -> int) plus this call's own inferred
        // method-level template bindings, merged in above — the same combined
        // approach static_call.rs's out_bindings already uses. `effective_params`
        // deliberately strips the method's own template names (so check_args can
        // still infer them from the arguments), so it can't be reused here: its
        // out_ty would leak the bare method template atom to the caller.
        // A by-ref argument that's a property (`array_push($this->items, $n)`
        // called through a helper method) mutates it exactly as much as an
        // explicit `$this->items = …` write would, regardless of whether the
        // param also declares `@param-out` — checked in its own pass since
        // the loop below only ever runs for `@param-out`-declared params.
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
                super::resolve_named_arg_type_index(&resolved.params, &call.args, i)
                    .and_then(|idx| call.args.get(idx))
                    .and_then(|arg| arg.value())
            {
                ea.check_byref_arg_purity(value, ctx, value.span);
            }
        }

        // A by-ref output parameter's written-back value derives from the
        // call's own arguments (e.g. `preg_match`'s `$matches` derives from
        // the tainted subject) — conservatively taint (or clear) it the same
        // "sticky" way `.=`/`??=` already treat their own result, rather
        // than leaving its taint bit untouched from whatever it happened to
        // hold before the call.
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
            let out_ty = substitute_static_in_return(ea.db, out_ty, fqcn, receiver_type_params);
            let out_ty = if bindings.is_empty() {
                out_ty
            } else {
                out_ty.substitute_templates(&bindings)
            };
            let out_ty =
                super::resolve_conditional_return(out_ty, ea.db, Some(&bindings), |name| {
                    super::conditional_param_type(
                        ea.db,
                        Some(&resolved.owner_fqcn),
                        &resolved.params,
                        &call.args,
                        arg_types,
                        name,
                    )
                });
            if param.out_ty.is_none() && super::has_unbound_template(&out_ty) {
                continue;
            }
            if param.is_variadic {
                for arg in call.args.iter().skip(i) {
                    if let Some(php_ast::owned::ExprKind::Variable(name)) =
                        arg.value().map(|v| &v.kind)
                    {
                        let var_name = name.as_ref().trim_start_matches('$');
                        ctx.set_var(var_name, out_ty.clone());
                        ctx.set_var_taint(var_name, args_taint);
                    }
                }
            } else if let Some(value) =
                super::resolve_named_arg_type_index(&resolved.params, &call.args, i)
                    .and_then(|idx| call.args.get(idx))
                    .and_then(|arg| arg.value())
            {
                if let php_ast::owned::ExprKind::Variable(name) = &value.kind {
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

        super::taint_byref_outputs(
            ea,
            ctx,
            &resolved.params,
            &call.args,
            Some(&call.object),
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

        // `@psalm-self-out Type` — report how this call narrows/changes the
        // receiver (including `$this`) for this one atomic. The caller merges
        // every atomic's contribution and writes the receiver variable once
        // (including `$this`), the same way a by-ref `@param-out` retypes its
        // argument above.
        if let Some(self_out_raw) = resolved.self_out.clone() {
            // A method template no parameter mentions can't be inferred, so it is `mixed`, not its bound.
            let uninferable: rustc_hash::FxHashMap<Name, Type> = resolved
                .template_params
                .iter()
                .filter(|tp| {
                    let tp = std::slice::from_ref(*tp);
                    !resolved
                        .params
                        .iter()
                        .any(|p| p.ty.as_deref().is_some_and(|t| mentions_template(t, tp)))
                })
                .map(|tp| (tp.name, Type::mixed()))
                .collect();
            let self_out_raw = if uninferable.is_empty() {
                self_out_raw
            } else {
                Arc::new(self_out_raw.substitute_templates(&uninferable))
            };
            let self_out_ty = substitute_static_in_return(
                ea.db,
                (*self_out_raw).clone(),
                fqcn,
                receiver_type_params,
            );
            let self_out_ty = if !bindings.is_empty() {
                // Widen literal argument types (e.g. a bare `"hello"` binding
                // `U`) before substituting — carrying a literal into the
                // receiver's type params is over-narrow and risks false
                // positives downstream, same as `widen_type_param` for `new`.
                let mut widened_bindings = bindings.clone();
                for v in widened_bindings.values_mut() {
                    *v = crate::stmt::widen_for_check(v.clone());
                }
                self_out_ty.substitute_templates(&widened_bindings)
            } else {
                self_out_ty
            };
            *self_out_out = Some(self_out_ty);
        }
        // A fluent `@return $this` hands back the receiver as `@psalm-self-out` left it.
        let fluent_self_out = self_out_out.as_ref().filter(|_| returns_this).cloned();

        // Bare-statement `@psalm-assert` — the method-call counterpart of
        // `call/function.rs`'s unconditional-assert block. Reuses the exact
        // per-assertion body the conditional if-true/if-false dispatch uses
        // (`apply_one_assertion`), which this hand-duplicated loop never
        // did: it never read `assertion.param_key`, never handled a
        // variadic param, and never resolved a named argument. `bindings`
        // is the fully merged class + method template scope computed
        // above, so a class-level `T` or a method-level `T` in the
        // assertion's type both substitute correctly.
        for assertion in resolved
            .assertions
            .iter()
            .filter(|a| a.kind == AssertionKind::Assert)
        {
            crate::narrowing::apply_one_assertion(
                assertion,
                &resolved.params,
                &call.args,
                Some(&call.object),
                ctx,
                Some(&bindings),
                ea.db,
                &ea.file,
            );
        }

        let return_ty = if !bindings.is_empty() {
            ret_raw.substitute_templates(&bindings)
        } else {
            ret_raw
        };
        let mut return_ty = crate::call::resolve_conditional_return(
            return_ty,
            ea.db,
            Some(&bindings),
            |param_name| {
                // `@return ($this is X ? A : B)`: `$this` is never a declared
                // parameter, so the lookup below always misses it — resolve it
                // to the receiver's own concrete type instead, mirroring the
                // `@if-this-is` receiver construction just above.
                if param_name == "this" {
                    return Some(Type::single(mir_types::Atomic::TNamedObject {
                        fqcn: Name::new(fqcn.as_ref()),
                        type_params: receiver_type_params.to_vec().into(),
                    }));
                }
                crate::call::conditional_param_type(
                    ea.db,
                    Some(resolved.owner_fqcn.as_ref()),
                    &resolved.params,
                    &call.args,
                    arg_types,
                    param_name,
                )
            },
        );
        if returns_generic_static {
            return_ty = super::args::clamp_type_args_to_bounds(ea.db, return_ty);
        }
        return_ty = crate::generic::bound_unbound_class_string_templates(
            return_ty,
            || crate::db::class_template_params(ea.db, resolved.template_scope.as_ref()),
            &ctx.template_param_names,
        );
        return_ty = bound_unbound_class_templates(
            return_ty,
            &resolved.template_scope,
            &ctx.template_param_names,
            resolved.native_return.as_ref(),
        );
        if let Some(self_out_ty) = fluent_self_out {
            return_ty = self_out_ty;
        }
        if is_throwing_dom_document_factory(&resolved.owner_fqcn, &method_name_lower) {
            return_ty = return_ty.falsy_stripped();
        }
        ea.apply_method_call_plugins(
            fqcn.as_ref(),
            resolved.owner_fqcn.as_ref(),
            method_name,
            &call.args,
            arg_types,
            span,
            ctx.self_fqcn.as_deref(),
            &mut return_ty,
        );
        if call.args.is_empty() && memoizable_result {
            if let Some(recv) = crate::narrowing::memoized_receiver_key(&call.object)
                .filter(|k| crate::narrowing::receiver_key_is_stable(ctx, k, ea.db))
            {
                let key = crate::narrowing::method_call_key(method_name);
                if let Some(refined) = ctx.get_prop_refined(&recv, &key) {
                    return_ty = refined.clone();
                }
            }
        }
        return_ty
    } else if crate::db::class_exists(ea.db, fqcn) && !crate::db::has_unknown_ancestor(ea.db, fqcn)
    {
        let (is_interface, is_abstract, is_trait) = crate::db::class_kind(ea.db, fqcn)
            .map(|k| (k.is_interface, k.is_abstract, k.is_trait))
            .unwrap_or((false, false, false));
        // Check for __call in the full inheritance chain (not just direct methods)
        let has_call_magic = crate::db::has_method_in_chain(ea.db, fqcn, "__call");
        // A trait body's $this is the future consuming class — the method may
        // be provided by the consumer, so an unresolved call is not undefined.
        // Also suppress when caller guarded with `method_exists($obj, 'method')`.
        let guarded_by_method_exists = ctx.is_method_guarded(
            extract_expr_guard_key(&call.object, ctx, ea.db, &ea.file),
            fqcn,
            &crate::util::php_ident_lowercase(method_name),
        );
        // Keyed like the static-call path, so a method this declaration lacks
        // but another declaration of the same class has still counts as called.
        ea.record_ref(
            Arc::from(format!("meth:{fqcn}::{method_name_lower}")),
            call.method.span,
        );
        if is_trait {
            // The call may be satisfied by whichever class ends up consuming
            // this trait — record a per-trait marker so DeadCodeAnalyzer can
            // credit any composing class's own private method of this name
            // as used, instead of only ever seeing the trait's own (failed)
            // resolution attempt.
            ea.record_ref(
                Arc::from(format!("traituse:{fqcn}::{method_name_lower}")),
                call.method.span,
            );
        }
        if has_call_magic {
            crate::taint::check_magic_call_sinks(ea, fqcn, &call.args, ctx, span);
            // `__call`'s own declared return type is more precise than a blanket
            // `mixed` — e.g. a fluent test-double stub typed `@return static`.
            resolve_method_from_db(ea.db, fqcn, "__call")
                .map(|call_magic| {
                    substitute_static_in_return(
                        ea.db,
                        call_magic.return_ty_raw,
                        fqcn,
                        receiver_type_params,
                    )
                })
                .unwrap_or_else(Type::mixed)
        } else if is_interface
            || is_abstract
            || is_trait
            || guarded_by_method_exists
            || sibling_has_call_magic
        {
            Type::mixed()
        } else {
            let (kind, severity) = if sibling_declares_method {
                (
                    IssueKind::PossiblyUndefinedMethod {
                        class: fqcn.to_string(),
                        method: method_name.to_string(),
                    },
                    Severity::Info,
                )
            } else {
                (
                    IssueKind::UndefinedMethod {
                        class: fqcn.to_string(),
                        method: method_name.to_string(),
                    },
                    Severity::Error,
                )
            };
            ea.emit(kind, severity, span);
            Type::mixed()
        }
    } else {
        Type::mixed()
    }
}

/// PHP 8 throws `DOMException` instead of returning `false`, but pre-8 code still guards against it.
fn is_throwing_dom_document_factory(owner: &str, method_lower: &str) -> bool {
    owner == "DOMDocument"
        && matches!(
            method_lower,
            "createelement"
                | "createelementns"
                | "createattribute"
                | "createcdatasection"
                | "createprocessinginstruction"
                | "createentityreference"
        )
}

/// Scalar and array atoms: values that can never be an object.
fn is_non_object_atom(a: &mir_types::Atomic) -> bool {
    use mir_types::Atomic::*;
    matches!(
        a,
        TInt | TLiteralInt(_)
            | TIntRange { .. }
            | TPositiveInt
            | TFloat
            | TIntegralFloat
            | TLiteralFloat(_, _)
            | TString
            | TNonEmptyString
            | TNonFalsyString
            | TRefinedString { .. }
            | TNumericString
            | TLiteralString(_)
            | TBool
            | TTrue
            | TFalse
            | TArray { .. }
            | TNonEmptyArray { .. }
            | TList { .. }
            | TNonEmptyList { .. }
            | TKeyedArray { .. }
    )
}

/// `$this->__construct()` inside `__wakeup`/`__clone`/`__unserialize`/`unserialize` re-initializes the object.
fn is_this_reinitialization(call: &MethodCallExpr, ctx: &FlowState) -> bool {
    let receiver_is_this = matches!(
        &call.object.kind,
        ExprKind::Variable(n) if &**n == "this"
    );
    receiver_is_this
        && ctx.current_method_name.as_deref().is_some_and(|m| {
            m.eq_ignore_ascii_case("__wakeup")
                || m.eq_ignore_ascii_case("__clone")
                || m.eq_ignore_ascii_case("__unserialize")
                || m.eq_ignore_ascii_case("unserialize")
        })
}

/// An `A&B` value is an instance of every part, so a method is missing when any
/// part alone would report it: a concrete class lacking it, with no `method_exists()` guard.
fn intersection_lacks_method(
    ea: &ExpressionAnalyzer<'_>,
    ctx: &FlowState,
    call: &MethodCallExpr,
    parts: &[Type],
    method_name: &str,
) -> bool {
    let method_lc = crate::util::php_ident_lowercase(method_name);
    let guard_key = extract_expr_guard_key(&call.object, ctx, ea.db, &ea.file);
    parts.iter().flat_map(|p| p.types.iter()).any(|part| {
        let Atomic::TNamedObject { fqcn, .. } = part else {
            return false;
        };
        let fqcn = crate::db::resolve_receiver_fqcn(ea.db, &ea.file, fqcn);
        crate::db::class_exists(ea.db, &fqcn)
            && !crate::db::has_unknown_ancestor(ea.db, &fqcn)
            && crate::db::class_kind(ea.db, &fqcn)
                .is_some_and(|k| !k.is_interface && !k.is_abstract && !k.is_trait)
            && !crate::db::has_method_in_chain(ea.db, &fqcn, "__call")
            && !ctx.is_method_guarded(guard_key.clone(), &fqcn, &method_lc)
    })
}

/// Why no atom of `receiver` resolves `method`: an unknown class, or a method only `__call()`
/// answers. `None` when some atom resolves it, or isn't an object.
fn unresolved_receiver_reason(
    ea: &ExpressionAnalyzer<'_>,
    receiver: &Type,
    method: &str,
) -> Option<String> {
    let mut reason = None;
    for atomic in &receiver.types {
        let fqcn = match atomic {
            mir_types::Atomic::TNamedObject { fqcn, .. }
            | mir_types::Atomic::TSelf { fqcn }
            | mir_types::Atomic::TStaticObject { fqcn }
            | mir_types::Atomic::TParent { fqcn } => fqcn,
            _ => return None,
        };
        let resolved = crate::db::resolve_receiver_fqcn(ea.db, &ea.file, fqcn);
        let here = if !crate::db::class_exists(ea.db, resolved.as_str()) {
            format!("class {fqcn} is not defined in the analyzed code")
        } else if !crate::db::has_method_in_chain(ea.db, resolved.as_str(), method)
            && crate::db::has_method_in_chain(ea.db, resolved.as_str(), "__call")
        {
            format!("{resolved}::{method}() is answered by __call()")
        } else {
            return None;
        };
        reason.get_or_insert(here);
    }
    reason
}

/// Sinks of a call on an object of class `fqcn`: `$pdo->query($sql)`, or `parent::prepare($sql)`
/// inside a `PDO` subclass.
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_receiver_sinks(
    ea: &mut ExpressionAnalyzer<'_>,
    fqcn: &str,
    method_name_lower: &str,
    receiver: &Expr,
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    span: Span,
) {
    if let Some(sink_kind) = classify_method_sink(ea.db, fqcn, method_name_lower) {
        // The statement comes first; later arguments are options and bound parameters.
        if let Some(value) = args.first().and_then(|arg| arg.value()) {
            if crate::taint::is_joomla_query_clause(ea.db, fqcn, method_name_lower) {
                crate::security::check_unquoted_clause_escape(ea, value, ctx);
            }
            let issue = sink_kind.issue();
            if reaches_sink(
                value,
                sink_kind.taint(),
                &issue,
                ctx,
                ea.db,
                &ea.file,
                ea.taint_summary,
            ) {
                ea.emit_taint(issue, span, value, sink_kind.taint(), ctx);
            }
        }
    }
    crate::taint::check_eloquent_mass_assignment(ea, fqcn, method_name_lower, args, ctx, span);
    let file = ea.file.clone();
    let values = crate::security_value::Values {
        ctx,
        db: ea.db,
        file: &file,
    };
    let sink_values =
        crate::taint::method_sink_value(ea.db, fqcn, method_name_lower, receiver, args, &values);
    for (value, kind) in sink_values {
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
            ea.emit_taint(issue, span, value, kind.taint(), ctx);
            break;
        }
    }
}

/// A name a method can be declared with.
fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c == '_' || c.is_ascii_alphabetic() || !c.is_ascii())
        && chars.all(|c| c == '_' || c.is_ascii_alphanumeric() || !c.is_ascii())
}

/// Whether `object` short-circuits through a `?->` earlier in the same chain.
fn receiver_chain_is_nullsafe(object: &Expr) -> bool {
    match &object.kind {
        ExprKind::NullsafeMethodCall(_) | ExprKind::NullsafePropertyAccess(_) => true,
        ExprKind::MethodCall(mc) => receiver_chain_is_nullsafe(&mc.object),
        ExprKind::PropertyAccess(pa) => receiver_chain_is_nullsafe(&pa.object),
        ExprKind::ArrayAccess(aa) => receiver_chain_is_nullsafe(&aa.array),
        _ => false,
    }
}
