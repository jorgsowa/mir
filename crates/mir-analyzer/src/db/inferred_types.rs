//! Demand-driven inferred return type lookups for body analysis.
//!
//! body-analysis callers use [`inferred_function_return_type_demand`] /
//! [`inferred_method_return_type_demand`] to resolve cross-file inferred
//! return types on demand via the salsa query graph.  No pre-committed
//! singleton is needed.

use std::sync::Arc;

use mir_types::Type;

use crate::body_analysis::InferredTypes;
use crate::db::{Fqcn, MirDatabase, ScopeKey, SourceFile};

/// Fixpoint iterations after which a cycle head's still-changing inferred
/// types widen to `mixed`, so an ever-growing type (`return [$this->f()];`)
/// converges instead of hitting salsa's iteration cap.
const WIDEN_AFTER_ITERATIONS: u32 = 3;

pub(crate) fn should_widen(cycle: &salsa::Cycle) -> bool {
    cycle.iteration() >= WIDEN_AFTER_ITERATIONS
}

/// Replace each entry of `value` absent from `last` with `mixed`.
pub(crate) fn widen_unstable<T: PartialEq>(
    last: &[T],
    value: &mut [T],
    ty: impl Fn(&mut T) -> &mut Type,
) {
    for entry in value.iter_mut() {
        if !last.contains(entry) {
            *ty(entry) = Type::mixed();
        }
    }
}

/// Demand-driven inferred return type lookup for a function.
///
/// Locates the file that declares `fqn` (the symbol index, else on demand),
/// then calls `infer_file_return_types` on that file. Salsa
/// memoizes both queries, so repeated lookups for the same function are free.
/// Returns `None` when the function is unknown.
pub fn inferred_function_return_type_demand(db: &dyn MirDatabase, fqn: &str) -> Option<Arc<Type>> {
    let sf = crate::db::function_loc(db, Fqcn::from_str(db, fqn))?.file();
    function_return_type_in(db, sf, fqn)
}

/// [`inferred_function_return_type_demand`] as seen from `file`: resolves the
/// declaration the same way [`crate::db::find_function_from`] does.
pub fn inferred_function_return_type_from(
    db: &dyn MirDatabase,
    file: &str,
    fqn: &str,
) -> Option<Arc<Type>> {
    let sf = crate::db::function_loc_from(db, file, Fqcn::from_str(db, fqn))?.file();
    function_return_type_in(db, sf, fqn)
}

/// Inferred return type of function `fqn` declared in `sf`, analyzing only
/// its own scope.
fn function_return_type_in(db: &dyn MirDatabase, sf: SourceFile, fqn: &str) -> Option<Arc<Type>> {
    let Some(inferred) = infer_scopes_matching(
        db,
        sf,
        |key| matches!(key, ScopeKey::Function(name, _) if name.as_ref() == fqn),
        None,
        false,
    ) else {
        return crate::db::infer_file_return_types(db, sf)
            .functions
            .get(fqn)
            .cloned();
    };
    inferred
        .iter()
        .flat_map(|types| types.functions.iter())
        .rfind(|(name, _)| name.as_ref() == fqn)
        .map(|(_, ty)| mir_codebase::definitions::wrap_var_type(ty.clone()))
}

/// Run `infer_member` on every declaration scope of `sf` that
/// `matches`, in source order. `None` when no scope matches — the symbol is
/// not a top-level declaration (e.g. an anonymous class), so callers fall
/// back to inferring the whole file.
fn infer_scopes_matching(
    db: &dyn MirDatabase,
    sf: SourceFile,
    matches: impl Fn(&ScopeKey) -> bool,
    method: Option<&str>,
    summarize_taint: bool,
) -> Option<Vec<Arc<InferredTypes>>> {
    let method: Option<Arc<str>> = method.map(Arc::from);
    let inferred: Vec<Arc<InferredTypes>> = crate::db::file_scopes(db, sf)
        .iter()
        .filter(|key| matches(key))
        .map(|key| {
            crate::db::infer_member(db, sf, key.clone(), method.clone(), summarize_taint).clone()
        })
        .collect();
    (!inferred.is_empty()).then_some(inferred)
}

/// Demand-driven inferred return type lookup for a method.
///
/// Locates the file that declares the class (the symbol index, else on
/// demand), then analyzes just that method of the class via
/// `infer_member`. `method_name_lower` must already be
/// ASCII-lowercased (PHP semantics). Returns `None` when the class or method
/// is unknown.
pub fn inferred_method_return_type_demand(
    db: &dyn MirDatabase,
    fqcn: &str,
    method_name_lower: &str,
) -> Option<Arc<Type>> {
    let sf = crate::db::class_like_loc(db, Fqcn::from_str(db, fqcn))?.file();
    let Some(inferred) = infer_scopes_matching(
        db,
        sf,
        |key| matches!(key, ScopeKey::ClassLike(name, _) if name.as_ref() == fqcn),
        Some(method_name_lower),
        false,
    ) else {
        return crate::db::infer_file_return_types(db, sf)
            .methods
            .get(&(Arc::<str>::from(fqcn), Arc::<str>::from(method_name_lower)))
            .cloned();
    };
    inferred
        .iter()
        .flat_map(|types| types.methods.iter())
        .rfind(|(class, name, _)| {
            class.as_ref() == fqcn && name.eq_ignore_ascii_case(method_name_lower)
        })
        .map(|(_, _, ty)| mir_codebase::definitions::wrap_var_type(ty.clone()))
}

/// Demand-driven inferred property type lookup, for a property with no
/// native type hint and no `@var` docblock (see `PropertyDef::ty`).
///
/// Locates the file that declares `fqcn` (the symbol index, else on demand),
/// then analyzes the constructors of every class-like declared in that file
/// via `infer_member`, collecting the union of types they
/// directly assign to the property (a subclass constructor in the same file
/// may assign it too). `fqcn` must be the property's DECLARING class (e.g.
/// `find_property_in_chain`'s owner), and `name` is case-sensitive (PHP
/// property names are). Returns `None` when the class is unknown or nothing
/// was inferred for it.
pub fn inferred_property_type_demand(
    db: &dyn MirDatabase,
    fqcn: &str,
    name: &str,
) -> Option<Arc<Type>> {
    let sf = crate::db::class_like_loc(db, Fqcn::from_str(db, fqcn))?.file();
    let declared_here = crate::db::file_scopes(db, sf)
        .iter()
        .any(|key| matches!(key, ScopeKey::ClassLike(class, _) if class.as_ref() == fqcn));
    let inferred = declared_here
        .then(|| {
            infer_scopes_matching(
                db,
                sf,
                |key| matches!(key, ScopeKey::ClassLike(..)),
                Some("__construct"),
                false,
            )
        })
        .flatten();
    let Some(inferred) = inferred else {
        return crate::db::infer_file_return_types(db, sf)
            .properties
            .get(&(Arc::<str>::from(fqcn), Arc::<str>::from(name)))
            .cloned();
    };
    let mut merged: Option<Type> = None;
    for (_, _, ty) in inferred
        .iter()
        .flat_map(|types| types.properties.iter())
        .filter(|(class, prop, _)| class.as_ref() == fqcn && prop.as_ref() == name)
    {
        match &mut merged {
            Some(existing) => existing.merge_with(ty),
            None => merged = Some(ty.clone()),
        }
    }
    merged.map(mir_codebase::definitions::wrap_var_type)
}

/// Stubs and other Composer packages' code aren't summarized.
pub(crate) fn summarizable(db: &dyn MirDatabase, callee: SourceFile, from: &str) -> bool {
    let path = callee.path(db);
    !crate::stubs::is_stub_path(path.as_ref()) && !crate::taint::is_dependency_of(path, from)
}

/// Taint summary of the user function `fqn` as seen from `file`; `None` for
/// stubs, dependencies, unknown functions, and bodies that move no taint.
pub fn function_taint_summary(
    db: &dyn MirDatabase,
    file: &str,
    fqn: &str,
) -> Option<crate::taint::TaintSummary> {
    if !db.taint_analysis() {
        return None;
    }
    let sf = crate::db::function_loc_from(db, file, Fqcn::from_str(db, fqn))?.file();
    if !summarizable(db, sf, file) {
        return None;
    }
    infer_scopes_matching(
        db,
        sf,
        |key| matches!(key, ScopeKey::Function(name, _) if name.as_ref() == fqn),
        None,
        true,
    )?
    .iter()
    .flat_map(|types| types.function_taint.iter())
    .rfind(|(name, _)| name.as_ref() == fqn)
    .map(|(_, summary)| summary.clone())
}

/// Taint summary of method `method_name_lower` declared on `owner_fqcn`, called from `file`.
pub fn method_taint_summary(
    db: &dyn MirDatabase,
    file: &str,
    owner_fqcn: &str,
    method_name_lower: &str,
) -> Option<crate::taint::TaintSummary> {
    if !db.taint_analysis()
        || crate::frameworks::wordpress::is_modelled_sql_method(db, owner_fqcn, method_name_lower)
    {
        return None;
    }
    let sf = crate::db::class_like_loc(db, Fqcn::from_str(db, owner_fqcn))?.file();
    if !summarizable(db, sf, file) {
        return None;
    }
    let mut summary = infer_scopes_matching(
        db,
        sf,
        |key| matches!(key, ScopeKey::ClassLike(name, _) if name.as_ref() == owner_fqcn),
        Some(method_name_lower),
        true,
    )?
    .iter()
    .flat_map(|types| types.method_taint.iter())
    .rfind(|(class, name, _)| {
        class.as_ref() == owner_fqcn && name.eq_ignore_ascii_case(method_name_lower)
    })
    .map(|(_, _, summary)| summary.clone())?;
    if crate::frameworks::wordpress::escapes_query_vars(owner_fqcn) {
        summary.param_sinks.retain(|sink| {
            !matches!(
                sink.issue,
                mir_issues::IssueKind::TaintedSql | mir_issues::IssueKind::UnquotedSqlEscape
            )
        });
    }
    Some(summary)
}

/// Source taint the function `owner` (or method `owner::method_lower`) writes to global `key`, from
/// its plain inference run: global writes are concrete, so they need no parameter labels.
pub(crate) fn plain_global_write(
    db: &dyn MirDatabase,
    file: &str,
    owner: &str,
    method_lower: Option<&str>,
    key: mir_types::Name,
) -> crate::taint::Taint {
    let found = match method_lower {
        Some(method) => crate::db::class_like_loc(db, Fqcn::from_str(db, owner))
            .map(|loc| loc.file())
            .filter(|sf| summarizable(db, *sf, file))
            .and_then(|sf| {
                infer_scopes_matching(
                    db,
                    sf,
                    |k| matches!(k, ScopeKey::ClassLike(name, _) if name.as_ref() == owner),
                    Some(method),
                    false,
                )
            })
            .map(|types| {
                types
                    .iter()
                    .flat_map(|t| t.method_taint.iter())
                    .filter(|(class, name, _)| {
                        class.as_ref() == owner && name.eq_ignore_ascii_case(method)
                    })
                    .fold(crate::taint::Taint::NONE, |acc, (_, _, s)| {
                        acc | s.global_write(key)
                    })
            }),
        None => crate::db::function_loc_from(db, file, Fqcn::from_str(db, owner))
            .map(|loc| loc.file())
            .filter(|sf| summarizable(db, *sf, file))
            .and_then(|sf| {
                infer_scopes_matching(
                    db,
                    sf,
                    |k| matches!(k, ScopeKey::Function(name, _) if name.as_ref() == owner),
                    None,
                    false,
                )
            })
            .map(|types| {
                types
                    .iter()
                    .flat_map(|t| t.function_taint.iter())
                    .filter(|(name, _)| name.as_ref() == owner)
                    .fold(crate::taint::Taint::NONE, |acc, (_, s)| {
                        acc | s.global_write(key)
                    })
            }),
    };
    found.unwrap_or(crate::taint::Taint::NONE).concrete()
}

/// [`function_taint_summary`] for reporting arguments at a call; `None` unless
/// the body may pass a parameter to a sink.
pub fn function_param_sinks(
    db: &dyn MirDatabase,
    file: &str,
    fqn: &str,
) -> Option<crate::taint::TaintSummary> {
    if !db.taint_analysis() {
        return None;
    }
    super::taint_sources::function_may_reach_sink(db, file, fqn)
        .then(|| function_taint_summary(db, file, fqn))
        .flatten()
}

/// [`method_taint_summary`] for reporting arguments at a call on an instance
/// of `class`; an abstract method's merges those of its implementations.
pub fn method_param_sinks(
    db: &dyn MirDatabase,
    file: &str,
    class: &str,
    method_name_lower: &str,
) -> Option<crate::taint::TaintSummary> {
    if !db.taint_analysis() {
        return None;
    }
    let implementations =
        super::taint_sources::method_implementations(db, class, method_name_lower);
    if !implementations.is_empty() {
        return implementations
            .iter()
            .filter_map(|implementor| {
                method_param_sinks(db, file, implementor.as_str(), method_name_lower)
            })
            .reduce(|mut merged, summary| {
                merged.merge(summary);
                merged
            });
    }
    let (owner, _) = crate::db::find_method_respecting_precedence(
        db,
        Fqcn::from_str(db, class),
        method_name_lower,
    )?;
    super::taint_sources::method_may_reach_sink(db, file, &owner, method_name_lower)
        .then(|| method_taint_summary(db, file, &owner, method_name_lower))
        .flatten()
}

/// Source taint the global `var` holds after the top-level code of `file`
/// or of the files joined to it by includes, and, with `with_writers`, what functions write to it.
pub fn global_var_taint(
    db: &dyn MirDatabase,
    file: &str,
    var: &str,
    with_writers: bool,
) -> crate::taint::Taint {
    if !db.taint_analysis() {
        return crate::taint::Taint::NONE;
    }
    let var = mir_types::Name::new(var);
    let Some(sf) = db.lookup_source_file(file) else {
        return crate::taint::Taint::NONE;
    };
    // Functions and methods writing it through `global` or `$GLOBALS`.
    let mut taint = if with_writers {
        super::taint_sources::global_write_taint(
            db,
            file,
            super::taint_sources::global_write_key(None, var.as_str()),
        )
    } else {
        crate::taint::Taint::NONE
    };
    for member in super::taint_sources::include_group(db, sf).iter() {
        if !super::taint_sources::global_may_read_source(db, *member, var) {
            continue;
        }
        for (name, member_taint) in
            &crate::db::infer_member(db, *member, ScopeKey::FileExec, None, false).global_taint
        {
            if *name == var {
                taint |= *member_taint;
            }
        }
    }
    taint
}

/// A variable the top-level code of an included file leaves defined.
pub(crate) struct IncludedVar {
    pub(crate) name: mir_types::Name,
    pub(crate) ty: Type,
    /// Every file the include may load assigns it on every path.
    pub(crate) definite: bool,
    pub(crate) taint: crate::taint::Taint,
}

/// Variables the include expression starting at `offset` in `file` defines in the including
/// scope, merged over every file it may load. Empty when no target is a workspace file.
/// Whether the include at `offset` may define variables it doesn't name: it names no file of the
/// analyzed project, or the file it runs may itself define any.
pub(crate) fn include_defines_any(db: &dyn MirDatabase, file: &str, offset: u32) -> bool {
    let Some(sf) = db.lookup_source_file(file) else {
        return true;
    };
    let sites = super::taint_sources::include_site_files(db, sf);
    let mut targets = sites.iter().filter(|(at, _)| *at == offset).peekable();
    if targets.peek().is_none() {
        return true;
    }
    targets.any(|(_, target)| {
        crate::db::infer_member(db, *target, ScopeKey::FileExec, None, false).top_level_defines_any
    })
}

pub(crate) fn included_file_vars(
    db: &dyn MirDatabase,
    file: &str,
    offset: u32,
) -> Vec<IncludedVar> {
    let Some(sf) = db.lookup_source_file(file) else {
        return Vec::new();
    };
    let sites = super::taint_sources::include_site_files(db, sf);
    let targets: Vec<SourceFile> = sites
        .iter()
        .filter(|(at, _)| *at == offset)
        .map(|(_, target)| *target)
        .collect();
    let mut out: Vec<IncludedVar> = Vec::new();
    for (index, target) in targets.iter().enumerate() {
        let state = crate::db::infer_member(db, *target, ScopeKey::FileExec, None, false);
        for var in out.iter_mut() {
            if !state
                .top_level_vars
                .iter()
                .any(|(name, _, _)| *name == var.name)
            {
                var.definite = false;
            }
        }
        for (name, ty, definite) in &state.top_level_vars {
            let taint = state
                .global_taint
                .iter()
                .filter(|(n, _)| n == name)
                .fold(crate::taint::Taint::NONE, |acc, (_, t)| acc | *t);
            match out.iter_mut().find(|var| var.name == *name) {
                Some(var) => {
                    var.ty.merge_with(ty);
                    var.definite &= *definite;
                    var.taint |= taint;
                }
                None => out.push(IncludedVar {
                    name: *name,
                    ty: (**ty).clone(),
                    definite: *definite && index == 0,
                    taint,
                }),
            }
        }
    }
    out
}
