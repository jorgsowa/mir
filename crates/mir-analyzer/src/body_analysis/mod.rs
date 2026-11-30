use rustc_hash::FxHashMap;
use std::cell::RefCell;
use std::sync::Arc;

use mir_issues::Issue;
use mir_types::{Name, Type};
use parking_lot::Mutex;

use crate::db::MirDatabase;
use crate::diagnostics::{
    check_expr_for_undefined_classes, check_name_class, check_type_hint_classes,
    collect_type_hint_class_refs, emit_unused_params, emit_unused_variables,
};
use crate::php_version::PhpVersion;
use crate::reference_key::ReferenceKeyCache;
use crate::symbol::{NavigationFact, ReferenceKind, ResolvedNavigationFact, ResolvedSymbol};

/// Calls `f` on every file-scope statement that is **not** a control-flow
/// wrapper, recursing into the bodies of `if`/`elseif`/`else`, `while`, `for`,
/// `foreach`, `do`/`while`, `switch`, `try`/`catch`/`finally`, bare blocks, and
/// braced namespaces to any depth. It never descends into a declaration's own
/// body, into closures, or into expressions — so callers see exactly the
/// declarations and other simple statements that live at file scope, whether or
/// not they are wrapped in conditional guards.
///
/// This exists because conditionally-declared symbols must be discoverable
/// identically to top-level ones: Laravel declares every global helper inside an
/// `if (! function_exists('foo')) { function foo() {} }` guard (as do Symfony
/// polyfills and WordPress pluggable functions). It mirrors the statement
/// recursion in `php_ast`'s `walk_owned_stmt`, kept as a standalone
/// borrow-transparent walk because the callers are not `OwnedVisitor`s and one
/// of them ([`crate::db::per_function`]) must return a reference tied to the
/// program's lifetime, which the visitor trait's elided lifetimes cannot express.
pub(crate) fn for_each_file_scope_decl<'a>(
    stmts: &'a [php_ast::owned::Stmt],
    f: &mut dyn FnMut(&'a php_ast::owned::Stmt),
) {
    for stmt in stmts.iter() {
        visit_file_scope_stmt(stmt, f);
    }
}

fn visit_file_scope_stmt<'a>(
    stmt: &'a php_ast::owned::Stmt,
    f: &mut dyn FnMut(&'a php_ast::owned::Stmt),
) {
    use php_ast::owned::{NamespaceBody, StmtKind};
    match &stmt.kind {
        StmtKind::If(s) => {
            visit_file_scope_stmt(&s.then_branch, f);
            for branch in s.elseif_branches.iter() {
                visit_file_scope_stmt(&branch.body, f);
            }
            if let Some(else_branch) = &s.else_branch {
                visit_file_scope_stmt(else_branch, f);
            }
        }
        StmtKind::While(s) => visit_file_scope_stmt(&s.body, f),
        StmtKind::For(s) => visit_file_scope_stmt(&s.body, f),
        StmtKind::Foreach(s) => visit_file_scope_stmt(&s.body, f),
        StmtKind::DoWhile(s) => visit_file_scope_stmt(&s.body, f),
        StmtKind::Switch(s) => {
            for case in s.body.cases.iter() {
                for inner in case.body.iter() {
                    visit_file_scope_stmt(inner, f);
                }
            }
        }
        StmtKind::TryCatch(t) => {
            for inner in t.body.stmts.iter() {
                visit_file_scope_stmt(inner, f);
            }
            for catch in t.catches.iter() {
                for inner in catch.body.stmts.iter() {
                    visit_file_scope_stmt(inner, f);
                }
            }
            if let Some(finally) = &t.finally {
                for inner in finally.stmts.iter() {
                    visit_file_scope_stmt(inner, f);
                }
            }
        }
        StmtKind::Block(b) => {
            for inner in b.stmts.iter() {
                visit_file_scope_stmt(inner, f);
            }
        }
        StmtKind::Declare(d) => {
            // Block form: `declare(strict_types=1) { function foo() {} }`.
            // Kept in lockstep with the collector's `walk_owned_stmt`, which also
            // descends into declare bodies, so both walks agree on what counts as
            // a file-scope declaration.
            if let Some(body) = &d.body {
                visit_file_scope_stmt(body, f);
            }
        }
        StmtKind::Namespace(ns) => {
            if let NamespaceBody::Braced(block) = &ns.body {
                for inner in block.stmts.iter() {
                    visit_file_scope_stmt(inner, f);
                }
            }
        }
        _ => f(stmt),
    }
}

/// Controls which side-effects the analysis passes perform.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum AnalysisMode {
    /// Full analysis: emits diagnostics, records reference locations, and
    /// tracks symbol definitions.
    Full,
    /// Inference-only (priming) pass: collects inferred function/method return
    /// types into the shared store. Skips reference location recording,
    /// symbol tracking, and top-level diagnostic emission so those locations
    /// are not double-counted by the subsequent `Full` pass.
    InferenceOnly,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct InferredTypes {
    pub(crate) functions: Vec<(Arc<str>, Type)>,
    pub(crate) methods: Vec<(Arc<str>, Arc<str>, Type)>,
    /// `(declaring_fqcn, property_name, inferred_type)` — see
    /// `BodyAnalyzer::record_property_inference`.
    pub(crate) properties: Vec<(Arc<str>, Arc<str>, Type)>,
    /// Non-empty taint summaries, keyed like `functions` / `methods`.
    pub(crate) function_taint: Vec<(Arc<str>, crate::taint::TaintSummary)>,
    pub(crate) method_taint: Vec<(Arc<str>, Arc<str>, crate::taint::TaintSummary)>,
    /// Source taint of each global variable after a file's top-level code.
    pub(crate) global_taint: Vec<(mir_types::Name, crate::taint::Taint)>,
    /// Variables a file's top-level code leaves defined: type, and whether every path assigns it.
    pub(crate) top_level_vars: Vec<(mir_types::Name, Arc<Type>, bool)>,
    /// Whether a file's top-level code may define variables it doesn't name, through `extract()`
    /// or an include outside the analyzed code.
    pub(crate) top_level_defines_any: bool,
}

/// Nearest ancestor `@param` docblock type for parameter `index` that refines
/// `own`'s native-only hint. Skipped for generic ancestors (unbound templates),
/// for types naming unresolvable classes (e.g. unexpanded `@psalm-type` aliases),
/// and for constructors, whose signature is unrelated to the parent's.
fn ancestor_param_refinement(
    db: &dyn MirDatabase,
    fqcn: &str,
    method_name_lower: &str,
    index: usize,
    own: &mir_codebase::definitions::DeclaredParam,
) -> Option<Arc<Type>> {
    if method_name_lower == "__construct" {
        return None;
    }
    let own_ty = own
        .ty
        .as_deref()
        .filter(|t| !t.from_docblock && !t.is_mixed())?;
    let receiver = crate::db::Fqcn::from_str(db, fqcn);
    crate::db::class_ancestors_by_fqcn(db, receiver)
        .iter()
        .skip(1)
        .find_map(|anc| {
            let anc_fqcn = crate::db::Fqcn::from_str(db, anc.as_ref());
            let m = crate::db::find_method_in_class(db, anc_fqcn, method_name_lower)?;
            let ty = m
                .params
                .get(index)?
                .ty
                .as_ref()
                .filter(|t| t.from_docblock)?;
            if !m.template_params.is_empty() {
                return None;
            }
            // A class template is read through the receiver's `@extends`/`@implements` binding.
            let ty = if crate::db::class_template_params(db, anc.as_ref())
                .is_some_and(|t| !t.is_empty())
            {
                let bindings =
                    crate::db::inherited_template_bindings(db, fqcn, &Default::default());
                let bound = ty.substitute_templates(&bindings);
                if crate::call::has_unbound_template(&bound) {
                    return None;
                }
                Arc::new(bound)
            } else {
                Arc::clone(ty)
            };
            let mut referenced = Vec::new();
            classes::collect_named_object_fqcns(&ty, &mut referenced);
            let resolvable = referenced
                .iter()
                .all(|c| crate::db::class_kind(db, c.as_ref()).is_some());
            (m.visibility != mir_codebase::definitions::Visibility::Private
                && resolvable
                // A child that adds `null` to the native type accepts it deliberately.
                && (ty.is_nullable() || !own_ty.is_nullable())
                && crate::subtype::is_subtype(db, &ty, own_ty))
            .then_some(ty)
        })
}

/// Look up `(params, return_ty, template_params, throws)` for a method via
/// the inheritance chain. Empty defaults when nothing resolves.
#[allow(clippy::type_complexity)]
fn method_chain_signature(
    db: &dyn MirDatabase,
    file: &str,
    fqcn: &str,
    method_name: &str,
) -> (
    Arc<[mir_codebase::definitions::DeclaredParam]>,
    Option<Type>,
    Vec<mir_codebase::definitions::TemplateParam>,
    Arc<[Arc<str>]>,
) {
    let method_name_lower = if method_name.bytes().any(|b| b.is_ascii_uppercase()) {
        std::borrow::Cow::Owned(method_name.to_ascii_lowercase())
    } else {
        std::borrow::Cow::Borrowed(method_name)
    };
    if let Some((_, storage)) = crate::db::find_method_in_chain(
        db,
        crate::db::Fqcn::from_str(db, fqcn),
        method_name_lower.as_ref(),
    ) {
        let fqcn_interned = crate::db::Fqcn::from_str(db, fqcn);
        let parent = crate::db::find_inheritdoc_parent(
            db,
            fqcn_interned,
            fqcn_interned,
            method_name_lower.as_ref(),
            &storage,
        );

        // A native `void` can't be refined by a parent's docblock.
        let own_has_docblock_return = storage
            .return_type
            .as_deref()
            .is_some_and(|t| t.from_docblock || t.is_void());
        let return_type = if own_has_docblock_return {
            storage.return_type.as_deref().cloned()
        } else {
            parent
                .as_ref()
                .and_then(|p| p.return_type.as_deref().cloned())
                .or_else(|| storage.return_type.as_deref().cloned())
        };

        let params: Arc<[mir_codebase::definitions::DeclaredParam]> = if let Some(ref p) = parent {
            storage
                .params
                .iter()
                .enumerate()
                .map(|(i, own)| {
                    if let Some(ty) =
                        ancestor_param_refinement(db, fqcn, &method_name_lower, i, own)
                    {
                        return mir_codebase::definitions::DeclaredParam {
                            ty: Some(ty),
                            ..own.clone()
                        };
                    }
                    let own_ty_is_docblock =
                        own.ty.as_deref().map(|t| t.from_docblock).unwrap_or(false);
                    let own_is_mixed_or_absent =
                        own.ty.as_deref().map(|t| t.is_mixed()).unwrap_or(true);
                    if !own_ty_is_docblock && own_is_mixed_or_absent {
                        if let Some(parent_param) =
                            crate::db::inheritdoc_param(&p.params, &storage.params, i)
                        {
                            if parent_param.ty.is_some() {
                                return mir_codebase::definitions::DeclaredParam {
                                    ty: parent_param.ty.clone(),
                                    ..own.clone()
                                };
                            }
                        }
                    }
                    own.clone()
                })
                .collect::<Vec<_>>()
                .into()
        } else {
            storage
                .params
                .iter()
                .enumerate()
                .map(|(i, own)| {
                    match ancestor_param_refinement(db, fqcn, &method_name_lower, i, own) {
                        Some(ty) => mir_codebase::definitions::DeclaredParam {
                            ty: Some(ty),
                            ..own.clone()
                        },
                        None => own.clone(),
                    }
                })
                .collect::<Vec<_>>()
                .into()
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
            Arc::from(storage.throws.as_slice())
        };

        // A docblock-shadowed builtin param/return type (P28) must not carry
        // its lenient bare name into this method's stored, canonical signature
        // as read by body-analysis flow-seeding — see
        // `reconcile_docblock_builtin_shadow`'s doc comment. Single choke
        // point for every `method_chain_signature` caller.
        let return_type =
            return_type.map(|t| crate::util::reconcile_docblock_builtin_shadow(db, file, t));
        let params = crate::util::reconcile_declared_params_for_body(db, file, params);

        return (params, return_type, template_params, throws);
    }
    (Arc::from([]), None, vec![], Arc::from([]))
}

/// Resolve the storage for this exact function declaration.
///
/// The collector already records each declaration's canonical FQN and source
/// range. Match the declaration by that range, then use the canonical function
/// index for the actual lookup. A same-short-name function in another namespace
/// is never a valid fallback for a declaration.
fn lookup_function_node_for_decl(
    db: &dyn MirDatabase,
    file: &str,
    decl: &php_ast::owned::FunctionDecl,
    source: &str,
    source_map: &php_rs_parser::source_map::SourceMap,
) -> Option<(Arc<str>, Arc<mir_codebase::definitions::FunctionDef>)> {
    let source_file = db.lookup_source_file(file)?;
    let (body_line, body_col) =
        crate::diagnostics::offset_to_line_col(source, decl.body.span.start, source_map);
    let short_name = decl.name.as_str().unwrap_or("");

    let definition = crate::db::collect_file_definitions(db, source_file)
        .slice
        .functions
        .iter()
        .find(|definition| {
            let Some(location) = definition.location.as_ref() else {
                return false;
            };
            location.file.as_ref() == file
                && definition.short_name.eq_ignore_ascii_case(short_name)
                && (location.line < body_line
                    || (location.line == body_line && location.col_start <= body_col))
                && (location.line_end > body_line
                    || (location.line_end == body_line && location.col_end >= body_col))
        })?;

    let fqn = Arc::clone(&definition.fqn);
    crate::db::find_function_from(db, file, crate::db::Fqcn::from_str(db, fqn.as_ref()))
        .map(|definition| (fqn, definition))
}

/// Canonical FQCN of a class-like declaration, matched by source range so a
/// declaration in a later `namespace X { }` block isn't resolved against the
/// file's first namespace. Falls back to the file namespace when nothing matches.
fn declared_class_like_fqcn(
    db: &dyn MirDatabase,
    file: &str,
    name: &str,
    body_span_start: u32,
    source: &str,
    source_map: &php_rs_parser::source_map::SourceMap,
) -> String {
    let (line, col) = crate::diagnostics::offset_to_line_col(source, body_span_start, source_map);
    let contains_body = |location: &Option<mir_types::Location>| {
        let Some(loc) = location.as_ref() else {
            return false;
        };
        loc.file.as_ref() == file
            && (loc.line < line || (loc.line == line && loc.col_start <= col))
            && (loc.line_end > line || (loc.line_end == line && loc.col_end >= col))
    };
    let matches_name = |short_name: &str| short_name.eq_ignore_ascii_case(name);

    if let Some(source_file) = db.lookup_source_file(file) {
        let slice = &crate::db::collect_file_definitions(db, source_file).slice;
        let found = slice
            .classes
            .iter()
            .find(|d| matches_name(&d.short_name) && contains_body(&d.location))
            .map(|d| &d.fqcn)
            .or_else(|| {
                slice
                    .interfaces
                    .iter()
                    .find(|d| matches_name(&d.short_name) && contains_body(&d.location))
                    .map(|d| &d.fqcn)
            })
            .or_else(|| {
                slice
                    .traits
                    .iter()
                    .find(|d| matches_name(&d.short_name) && contains_body(&d.location))
                    .map(|d| &d.fqcn)
            })
            .or_else(|| {
                slice
                    .enums
                    .iter()
                    .find(|d| matches_name(&d.short_name) && contains_body(&d.location))
                    .map(|d| &d.fqcn)
            });
        if let Some(fqcn) = found {
            return fqcn.to_string();
        }
    }
    crate::db::prefix_file_namespace(db, file, name)
}

/// Build `DeclaredParam`s directly from the declaration AST when no storage match is
/// available.  Defaults are typed as `mixed` since their value type isn't tracked.
fn ast_derived_fn_params(params: &[php_ast::owned::Param]) -> Vec<mir_codebase::DeclaredParam> {
    params
        .iter()
        .map(|p| mir_codebase::DeclaredParam {
            closure_this: None,
            name: Name::new(p.name.as_str().unwrap_or("")),
            ty: None,
            out_ty: None,
            doc_type_raw: None,
            doc_type_file: None,
            has_default: p.default.is_some(),
            default_text: None,
            is_variadic: p.variadic,
            is_byref: p.by_ref,
            is_optional: p.default.is_some() || p.variadic,
        })
        .collect()
}

/// Walk top-level statements (recursing into braced namespaces) and collect
/// Kind of a top-level symbol declaration, used for duplicate detection.
#[derive(Clone, Copy)]
enum DeclKind {
    Class,
    Interface,
    Trait,
    Enum,
    Function,
}

/// Collect the fully-qualified name, span, and kind of every top-level
/// declaration in `stmts`. The `ns_prefix` tracks the current resolved
/// namespace (e.g. `"Aye\\"` or `""`).
///
/// Classes, interfaces, traits, and enums share one PHP symbol namespace;
/// functions occupy a separate namespace. Both are collected into the same
/// output vec so the caller can build the appropriate seen-maps.
fn collect_decl_spans(
    stmts: &[php_ast::owned::Stmt],
    ns_prefix: &str,
    out: &mut Vec<(String, php_ast::Span, DeclKind)>,
) {
    use php_ast::owned::{NamespaceBody, StmtKind};
    // Track the prefix of the current unbraced (`namespace A;`) namespace as we
    // walk siblings. A file may switch namespaces several times, e.g.
    // `namespace A; class Foo {} namespace B; class Foo {}` declares the distinct
    // `A\Foo` and `B\Foo`, so each symbol must use the prefix in effect at its position.
    let mut current_prefix = ns_prefix.to_string();
    for stmt in stmts {
        match &stmt.kind {
            StmtKind::Class(d) => {
                let name = d.name.as_ref().and_then(|n| n.as_str()).unwrap_or("");
                out.push((
                    format!("{current_prefix}{name}"),
                    stmt.span,
                    DeclKind::Class,
                ));
            }
            StmtKind::Interface(d) => {
                let name = d.name.as_str().unwrap_or("");
                out.push((
                    format!("{current_prefix}{name}"),
                    stmt.span,
                    DeclKind::Interface,
                ));
            }
            StmtKind::Trait(d) => {
                let name = d.name.as_str().unwrap_or("");
                out.push((
                    format!("{current_prefix}{name}"),
                    stmt.span,
                    DeclKind::Trait,
                ));
            }
            StmtKind::Enum(d) => {
                let name = d.name.as_str().unwrap_or("");
                out.push((format!("{current_prefix}{name}"), stmt.span, DeclKind::Enum));
            }
            StmtKind::Function(d) => {
                let name = d.name.as_str().unwrap_or("");
                out.push((
                    format!("{current_prefix}{name}"),
                    stmt.span,
                    DeclKind::Function,
                ));
            }
            StmtKind::Namespace(ns) => {
                let raw_ns = ns.name.as_ref().map(|n| n.join_parts()).unwrap_or_default();
                let child_prefix = if raw_ns.is_empty() {
                    String::new()
                } else {
                    format!("{raw_ns}\\")
                };
                match &ns.body {
                    NamespaceBody::Braced(block) => {
                        collect_decl_spans(&block.stmts, &child_prefix, out);
                    }
                    // Unbraced: the declarations that follow are flat siblings,
                    // so this prefix applies until the next `namespace` statement.
                    NamespaceBody::Simple => current_prefix = child_prefix,
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// Emit `Duplicate*` issues for any symbol declared more than once in `stmts`.
///
/// Classes, interfaces, traits, and enums share one PHP symbol namespace
/// (a `class Foo` and an `interface Foo` in the same file is a fatal error).
/// Functions occupy their own namespace and are checked independently.
pub(crate) fn check_duplicate_declarations(
    stmts: &[php_ast::owned::Stmt],
    file: &Arc<str>,
    source: &str,
    source_map: &php_rs_parser::source_map::SourceMap,
    issues: &mut Vec<Issue>,
) {
    let mut decls: Vec<(String, php_ast::Span, DeclKind)> = Vec::new();
    collect_decl_spans(stmts, "", &mut decls);

    // Class-like namespace: class + interface + trait + enum all share one map.
    let mut seen_class_like: FxHashMap<Name, ()> = FxHashMap::default();
    // Function namespace is separate.
    let mut seen_fns: FxHashMap<Name, ()> = FxHashMap::default();

    for (fqn, span, kind) in &decls {
        let key = Name::from(fqn.as_str()).ascii_lowercase();
        let seen = match kind {
            DeclKind::Function => &mut seen_fns,
            _ => &mut seen_class_like,
        };
        if let std::collections::hash_map::Entry::Vacant(e) = seen.entry(key) {
            e.insert(());
        } else {
            // Emit on the second (and subsequent) occurrences.
            let start = crate::parser::skip_leading_attributes(source, span.start);
            let (line, col_start) =
                crate::diagnostics::offset_to_line_col(source, start, source_map);
            let (line_end, col_end) =
                crate::diagnostics::offset_to_line_col(source, span.end, source_map);
            let issue_kind = match kind {
                DeclKind::Class => mir_issues::IssueKind::DuplicateClass { name: fqn.clone() },
                DeclKind::Interface => {
                    mir_issues::IssueKind::DuplicateInterface { name: fqn.clone() }
                }
                DeclKind::Trait => mir_issues::IssueKind::DuplicateTrait { name: fqn.clone() },
                DeclKind::Enum => mir_issues::IssueKind::DuplicateEnum { name: fqn.clone() },
                DeclKind::Function => {
                    mir_issues::IssueKind::DuplicateFunction { name: fqn.clone() }
                }
            };
            issues.push(Issue::new(
                issue_kind,
                mir_issues::Location {
                    file: file.clone(),
                    line,
                    line_end,
                    col_start,
                    col_end,
                },
            ));
        }
    }
}

/// Container-kind parameters for one method-body analysis. Captures the
/// divergences between the class / trait / enum and plain / typed paths so
/// the shared [`BodyAnalyzer::analyze_method_scope`] core reproduces each
/// call site's behavior exactly:
///
/// - traits and enums have no parent class context (`parent_fqcn: None`);
/// - enums never treat `__construct` specially;
/// - missing-return and `__toString` checks run only on the untyped class
///   path (Full mode);
/// - docblock template params bind only on the untyped class path;
/// - parameter default-value expressions are analyzed only on class paths.
pub(crate) struct MethodScopeCx {
    pub fqcn: Arc<str>,
    pub parent_fqcn: Option<Arc<str>>,
    pub detect_ctor: bool,
    pub with_templates: bool,
    pub check_returns: bool,
    pub analyze_param_defaults: bool,
    pub strict_types: bool,
}

/// PHP's deprecation of an optional parameter before a required one (8.0+), with each
/// version's message and exemptions; reported for every function, method and closure.
pub(crate) fn check_optional_before_required(
    stmts: &[php_ast::owned::Stmt],
    php_version: PhpVersion,
    file: &Arc<str>,
    source: &str,
    source_map: &php_rs_parser::source_map::SourceMap,
    issues: &mut Vec<Issue>,
) {
    if php_version < PhpVersion::new(8, 0) {
        return;
    }
    let mut visitor = ParamOrderVisitor {
        php_version,
        scope: crate::parser::NameScope::default(),
        classes: Vec::new(),
        functions: Vec::new(),
        file,
        source,
        source_map,
        issues,
    };
    for stmt in stmts {
        let _ = php_ast::owned::visitor::OwnedVisitor::visit_stmt(&mut visitor, stmt);
    }
}

/// Span, message, issue kind, and whether the message takes the 8.4 function-name prefix.
type Finding = (
    php_ast::Span,
    String,
    fn(String) -> mir_issues::IssueKind,
    bool,
);

/// A typed parameter whose type has no `null` (`int $a = null`): nullable only through its default.
fn implicitly_nullable(p: &php_ast::owned::Param) -> bool {
    use php_ast::owned::{ExprKind, TypeHintKind};
    let (Some(hint), Some(default)) = (&p.type_hint, &p.default) else {
        return false;
    };
    let declares_null = |h: &php_ast::owned::TypeHint| {
        matches!(
            &h.kind,
            TypeHintKind::Keyword(
                php_ast::ast::BuiltinType::Null | php_ast::ast::BuiltinType::Mixed,
                _
            )
        )
    };
    matches!(default.kind, ExprKind::Null)
        && match &hint.kind {
            TypeHintKind::Nullable(_) => false,
            TypeHintKind::Union(parts) => !parts.iter().any(declares_null),
            _ => !declares_null(hint),
        }
}

struct ParamOrderVisitor<'a> {
    php_version: PhpVersion,
    scope: crate::parser::NameScope,
    /// Enclosing class-likes, and whether each is anonymous.
    classes: Vec<(String, bool)>,
    /// Enclosing functions as PHP names a closure's scope, and whether PHP's NUL byte in an
    /// anonymous class name cuts it short.
    functions: Vec<(String, bool)>,
    file: &'a Arc<str>,
    source: &'a str,
    source_map: &'a php_rs_parser::source_map::SourceMap,
    issues: &'a mut Vec<Issue>,
}

impl ParamOrderVisitor<'_> {
    fn qualify(&self, name: &str) -> String {
        self.scope.qualify(name)
    }

    fn in_function(
        &mut self,
        scope: (String, bool),
        body: impl FnOnce(&mut Self) -> std::ops::ControlFlow<()>,
    ) -> std::ops::ControlFlow<()> {
        self.functions.push(scope);
        let flow = body(self);
        self.functions.pop();
        flow
    }

    /// `null` default on a typed parameter, which PHP exempts depending on the version.
    fn exempt(&self, p: &php_ast::owned::Param) -> bool {
        use php_ast::owned::{ExprKind, TypeHintKind};
        let (Some(hint), Some(default)) = (&p.type_hint, &p.default) else {
            return false;
        };
        if !matches!(default.kind, ExprKind::Null) {
            return false;
        }
        if self.php_version < PhpVersion::new(8, 1) {
            return true;
        }
        if self.php_version < PhpVersion::new(8, 3) {
            return !matches!(hint.kind, TypeHintKind::Nullable(_));
        }
        implicitly_nullable(p)
    }

    fn check(&mut self, params: &[php_ast::owned::Param], function: impl FnOnce() -> String) {
        use mir_issues::IssueKind;
        let is_required = |p: &php_ast::owned::Param| p.default.is_none() && !p.variadic;
        let is_promoted = |p: &php_ast::owned::Param| {
            p.modifiers.visibility.is_some()
                || p.modifiers.set_visibility.is_some()
                || p.modifiers.is_readonly
                || p.modifiers.is_final
        };
        let mut found: Vec<Finding> = Vec::new();
        let deprecation_8_4 = self.php_version >= PhpVersion::new(8, 4);
        // A promoted one is the parser's `default-value-type` compile error.
        if deprecation_8_4 {
            for p in params
                .iter()
                .filter(|p| implicitly_nullable(p) && !is_promoted(p))
            {
                found.push((
                    p.span,
                    format!(
                        "Implicitly marking parameter ${} as nullable is deprecated, the explicit nullable type must be used instead",
                        p.name.as_str().unwrap_or_default()
                    ),
                    |message| IssueKind::ImplicitlyNullableParameter { message },
                    true,
                ));
            }
        }
        let order = |message| IssueKind::OptionalParameterBeforeRequired { message };
        if let Some(last_required) = params.iter().rposition(is_required) {
            if self.php_version < PhpVersion::new(8, 1) {
                for (idx, required) in params.iter().enumerate().filter(|(_, p)| is_required(p)) {
                    if let Some(optional) = params[..idx]
                        .iter()
                        .find(|p| p.default.is_some() && !self.exempt(p))
                    {
                        found.push((
                            required.span,
                            format!(
                                "Required parameter ${} follows optional parameter ${}",
                                required.name.as_str().unwrap_or_default(),
                                optional.name.as_str().unwrap_or_default()
                            ),
                            order,
                            true,
                        ));
                    }
                }
            } else {
                let required = params[last_required].name.as_str().unwrap_or_default();
                for optional in params[..last_required]
                    .iter()
                    .filter(|p| p.default.is_some() && !self.exempt(p))
                {
                    found.push((
                        optional.span,
                        format!(
                            "Optional parameter ${} declared before required parameter ${required} is implicitly treated as a required parameter",
                            optional.name.as_str().unwrap_or_default()
                        ),
                        order,
                        true,
                    ));
                }
            }
        }
        if found.is_empty() {
            return;
        }
        let prefix = if deprecation_8_4 {
            format!("{}(): ", function())
        } else {
            String::new()
        };
        for (span, message, kind, prefixed) in found {
            let message = if prefixed {
                format!("{prefix}{message}")
            } else {
                message
            };
            let (line, col_start) =
                crate::diagnostics::offset_to_line_col(self.source, span.start, self.source_map);
            let (line_end, col_end) =
                crate::diagnostics::offset_to_line_col(self.source, span.end, self.source_map);
            self.issues.push(
                Issue::new(
                    kind(message),
                    mir_issues::Location {
                        file: self.file.clone(),
                        line,
                        line_end,
                        col_start,
                        col_end: crate::diagnostics::clamp_col_end(
                            line, line_end, col_start, col_end,
                        ),
                    },
                )
                .with_snippet(crate::parser::span_text(self.source, span).unwrap_or_default()),
            );
        }
    }

    fn with_class(&mut self, name: String, anonymous: bool, members: impl FnOnce(&mut Self)) {
        self.classes.push((name, anonymous));
        members(self);
        self.classes.pop();
    }

    /// Checks the method and returns its scope for closures inside it.
    fn method(&mut self, m: &php_ast::owned::MethodDecl) -> (String, bool) {
        let (class, anonymous) = self.classes.last().cloned().unwrap_or_default();
        let name = m.name.as_str().unwrap_or_default().to_string();
        // PHP's anonymous class name holds a NUL byte, so its message stops before `::m`.
        if anonymous {
            self.check(&m.params, || class.clone());
            (class, true)
        } else {
            let function = format!("{class}::{name}");
            self.check(&m.params, || function.clone());
            (format!("{function}()"), false)
        }
    }
}

impl php_ast::owned::visitor::OwnedVisitor for ParamOrderVisitor<'_> {
    type Break = ();

    fn visit_stmt(&mut self, stmt: &php_ast::owned::Stmt) -> std::ops::ControlFlow<()> {
        use php_ast::owned::StmtKind;
        match &stmt.kind {
            StmtKind::Namespace(_) | StmtKind::Use(_) => {
                if let Some(outer) = self.scope.enter(stmt) {
                    let flow = crate::recursion::walk_stmt(self, stmt);
                    self.scope = outer;
                    return flow;
                }
            }
            StmtKind::Function(f) => {
                let name = self.qualify(f.name.as_str().unwrap_or_default());
                self.check(&f.params, || name.clone());
                return self.in_function((format!("{name}()"), false), |v| {
                    crate::recursion::walk_stmt(v, stmt)
                });
            }
            StmtKind::Class(c) => {
                let name =
                    self.qualify(c.name.as_ref().and_then(|n| n.as_str()).unwrap_or_default());
                let mut flow = std::ops::ControlFlow::Continue(());
                self.with_class(name, false, |v| flow = crate::recursion::walk_stmt(v, stmt));
                return flow;
            }
            StmtKind::Interface(d) => {
                let name = self.qualify(d.name.as_str().unwrap_or_default());
                let mut flow = std::ops::ControlFlow::Continue(());
                self.with_class(name, false, |v| flow = crate::recursion::walk_stmt(v, stmt));
                return flow;
            }
            StmtKind::Trait(d) => {
                let name = self.qualify(d.name.as_str().unwrap_or_default());
                let mut flow = std::ops::ControlFlow::Continue(());
                self.with_class(name, false, |v| flow = crate::recursion::walk_stmt(v, stmt));
                return flow;
            }
            StmtKind::Enum(d) => {
                let name = self.qualify(d.name.as_str().unwrap_or_default());
                let mut flow = std::ops::ControlFlow::Continue(());
                self.with_class(name, false, |v| flow = crate::recursion::walk_stmt(v, stmt));
                return flow;
            }
            _ => {}
        }
        crate::recursion::walk_stmt(self, stmt)
    }

    fn visit_class_member(
        &mut self,
        member: &php_ast::owned::ClassMember,
    ) -> std::ops::ControlFlow<()> {
        if let php_ast::owned::ClassMemberKind::Method(m) = &member.kind {
            let scope = self.method(m);
            return self.in_function(scope, |v| {
                php_ast::owned::visitor::walk_owned_class_member(v, member)
            });
        }
        php_ast::owned::visitor::walk_owned_class_member(self, member)
    }

    fn visit_enum_member(
        &mut self,
        member: &php_ast::owned::EnumMember,
    ) -> std::ops::ControlFlow<()> {
        if let php_ast::owned::EnumMemberKind::Method(m) = &member.kind {
            let scope = self.method(m);
            return self.in_function(scope, |v| {
                php_ast::owned::visitor::walk_owned_enum_member(v, member)
            });
        }
        php_ast::owned::visitor::walk_owned_enum_member(self, member)
    }

    fn visit_expr(&mut self, expr: &php_ast::owned::Expr) -> std::ops::ControlFlow<()> {
        use php_ast::owned::ExprKind;
        let params = match &expr.kind {
            ExprKind::Closure(c) => &c.params,
            ExprKind::ArrowFunction(f) => &f.params,
            ExprKind::AnonymousClass(class) => {
                let name = self.scope.anonymous_class_name(class, self.php_version);
                let mut flow = std::ops::ControlFlow::Continue(());
                self.with_class(name, true, |v| flow = crate::recursion::walk_expr(v, expr));
                return flow;
            }
            _ => return crate::recursion::walk_expr(self, expr),
        };
        let (line, _) =
            crate::diagnostics::offset_to_line_col(self.source, expr.span.start, self.source_map);
        let scope = match self.functions.last() {
            Some((enclosing, true)) => (format!("{{closure:{enclosing}"), true),
            Some((enclosing, false)) => (format!("{{closure:{enclosing}:{line}}}"), false),
            None => (format!("{{closure:{}:{line}}}", self.file), false),
        };
        let name = scope.0.clone();
        self.check(params, || name);
        self.in_function(scope, |v| crate::recursion::walk_expr(v, expr))
    }
}

/// Returns `true` if `source` contains a top-level `declare(strict_types=1)`.
/// PHP mandates the directive appear before any other code, so scanning the
/// first 1 KiB is sufficient and reliable for well-formed files.
pub(crate) fn is_strict_types_file(source: &str) -> bool {
    let end = source.floor_char_boundary(source.len().min(1024));
    let prefix = &source[..end];
    prefix.contains("declare(strict_types=1)") || prefix.contains("declare(strict_types = 1)")
}

pub(crate) struct BodyAnalyzer<'a> {
    db: &'a dyn MirDatabase,
    php_version: PhpVersion,
    mode: AnalysisMode,
    /// When false, walks skip `ResolvedSymbol` recording entirely — set for
    /// diagnostics-only consumers (`BatchOptions::skip_symbols`) so per-
    /// reference Type clones aren't built just to be discarded.
    pub(crate) collect_symbols: bool,
    /// When false, any recorded symbol keeps only navigation shape and uses a
    /// cheap placeholder type instead of cloning the fully-resolved payload.
    pub(crate) capture_symbol_types: bool,
    /// When true, only record symbols that map to a codebase-level
    /// [`crate::Name`]. Used by targeted cursor-name resolution, which does
    /// not need locals or receiver-gap markers.
    pub(crate) codebase_symbols_only: bool,
    /// When false, skip recording reference-location postings. Targeted
    /// cursor navigation does not commit or read them back.
    pub(crate) record_reference_locations: bool,
    /// When true, collect compact codebase-name navigation facts.
    pub(crate) collect_navigation_facts: bool,
    /// When true, collect compact typed facts for codebase symbol resolution.
    pub(crate) collect_resolved_navigation_facts: bool,
    /// When true, retain compact inferred return/property facts from the walk.
    pub(crate) collect_inferred_types: bool,
    /// When set, class-like scopes analyze only the method with this
    /// ASCII-lowercased name and skip every other method body.
    pub(crate) only_method: Option<Arc<str>>,
    /// Analyze top-level code for the taint its global variables end up with.
    pub(crate) collect_global_taint: bool,
    /// Label parameters so the walk records the taint summaries callers' taint checks read.
    pub(crate) summarize_taint: bool,
    inferred_types: Arc<Mutex<InferredTypes>>,
    reference_key_cache: Arc<Mutex<ReferenceKeyCache>>,
    navigation_facts: RefCell<Vec<NavigationFact>>,
    resolved_navigation_facts: RefCell<Vec<ResolvedNavigationFact>>,
}

impl<'a> BodyAnalyzer<'a> {
    pub(crate) fn new(db: &'a dyn MirDatabase, php_version: PhpVersion) -> Self {
        Self {
            db,
            php_version,
            mode: AnalysisMode::Full,
            collect_symbols: true,
            capture_symbol_types: true,
            codebase_symbols_only: false,
            record_reference_locations: true,
            collect_navigation_facts: false,
            collect_resolved_navigation_facts: false,
            collect_inferred_types: false,
            only_method: None,
            collect_global_taint: false,
            summarize_taint: false,
            inferred_types: Arc::new(Mutex::new(InferredTypes::default())),
            reference_key_cache: Arc::new(Mutex::new(ReferenceKeyCache::default())),
            navigation_facts: RefCell::new(Vec::new()),
            resolved_navigation_facts: RefCell::new(Vec::new()),
        }
    }

    pub(crate) fn new_inference_only(db: &'a dyn MirDatabase, php_version: PhpVersion) -> Self {
        Self {
            db,
            php_version,
            mode: AnalysisMode::InferenceOnly,
            collect_symbols: true,
            capture_symbol_types: true,
            codebase_symbols_only: false,
            record_reference_locations: true,
            collect_navigation_facts: false,
            collect_resolved_navigation_facts: false,
            collect_inferred_types: true,
            only_method: None,
            collect_global_taint: false,
            summarize_taint: false,
            inferred_types: Arc::new(Mutex::new(InferredTypes::default())),
            reference_key_cache: Arc::new(Mutex::new(ReferenceKeyCache::default())),
            navigation_facts: RefCell::new(Vec::new()),
            resolved_navigation_facts: RefCell::new(Vec::new()),
        }
    }

    pub(crate) fn take_inferred_types(&self) -> InferredTypes {
        let types = Arc::clone(&self.inferred_types);
        Arc::try_unwrap(types)
            .map(|mutex| mutex.into_inner())
            .unwrap_or_else(|arc| arc.lock().clone())
    }

    pub(crate) fn issue_buffer(&self) -> mir_issues::IssueBuffer {
        let buf = mir_issues::IssueBuffer::new();
        if self.mode == AnalysisMode::Full {
            buf
        } else {
            buf.discarding()
        }
    }

    /// Records the declaration name token before `body_start` (or inside
    /// `region` for members) as a navigation fact.
    fn push_decl_name_fact(&self, ident: &php_ast::owned::Ident, name: crate::Name) {
        if !self.collect_navigation_facts || ident.as_str().is_none_or(str::is_empty) {
            return;
        }
        self.navigation_facts.borrow_mut().push(NavigationFact {
            span: ident.span,
            expr_span: None,
            name,
        });
    }

    pub(crate) fn take_navigation_facts(&self) -> Vec<NavigationFact> {
        std::mem::take(&mut *self.navigation_facts.borrow_mut())
    }

    pub(crate) fn take_resolved_navigation_facts(&self) -> Vec<ResolvedNavigationFact> {
        std::mem::take(&mut *self.resolved_navigation_facts.borrow_mut())
    }

    fn record_function_inference(&self, fqn: &Arc<str>, inferred: &Type) {
        if self.collect_inferred_types {
            let mut types = self.inferred_types.lock();
            types.functions.push((fqn.clone(), inferred.clone()));
        }
    }

    fn record_function_taint(&self, fqn: &Arc<str>, summary: crate::taint::TaintSummary) {
        if self.collect_inferred_types && !summary.is_empty() {
            self.inferred_types
                .lock()
                .function_taint
                .push((fqn.clone(), summary));
        }
    }

    fn record_top_level_state(&self, ctx: &crate::flow_state::FlowState) {
        let mut types = self.inferred_types.lock();
        types.global_taint = ctx
            .tainted_vars
            .iter()
            .map(|(name, taint)| (*name, taint.concrete()))
            .filter(|(_, taint)| !taint.is_empty())
            .collect();
        let mut vars: Vec<_> = ctx
            .vars
            .iter()
            .filter(|(name, _)| {
                ctx.var_possibly_defined_sym(**name)
                    && name.as_str() != "this"
                    && !crate::util::is_superglobal_name(name.as_str())
            })
            .map(|(name, ty)| (*name, ty.clone(), ctx.var_is_defined_sym(*name)))
            .collect();
        vars.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
        types.top_level_vars = vars;
        types.top_level_defines_any = ctx.has_dynamic_var_def;
    }

    fn record_method_taint(&self, fqcn: &str, name: &str, summary: crate::taint::TaintSummary) {
        if self.collect_inferred_types && !summary.is_empty() {
            self.inferred_types.lock().method_taint.push((
                Arc::from(fqcn),
                Arc::from(name),
                summary,
            ));
        }
    }

    fn record_method_inference(&self, fqcn: &str, name: &str, inferred: &Type) {
        if self.collect_inferred_types {
            let mut types = self.inferred_types.lock();
            types
                .methods
                .push((Arc::from(fqcn), Arc::from(name), inferred.clone()));
        }
    }

    /// Records an inferred type for a property with no native/docblock type
    /// (see `PropertyDef::ty`/`has_native_type`) — the union of what its
    /// declaring constructor directly assigned to it, read out of
    /// `FlowState::prop_refined` after the constructor body is analyzed.
    /// `fqcn` is the DECLARING class (from `find_property_in_chain`'s
    /// owner), not necessarily the class whose constructor was analyzed —
    /// same property-name convention as `find_property_in_chain` itself.
    pub(crate) fn record_property_inference(&self, fqcn: &str, name: &str, inferred: &Type) {
        if self.collect_inferred_types {
            let mut types = self.inferred_types.lock();
            types
                .properties
                .push((Arc::from(fqcn), Arc::from(name), inferred.clone()));
        }
    }

    pub(crate) fn class_ref_key(&self, fqcn: &str) -> Arc<str> {
        self.reference_key_cache.lock().class(fqcn)
    }

    pub(crate) fn method_ref_key(&self, class: &str, name: &str) -> Arc<str> {
        Arc::from(format!("meth:{class}::{name}"))
    }

    pub(crate) fn propdecl_ref_key(&self, name: &str) -> Arc<str> {
        Arc::from(format!("propdecl:{name}"))
    }

    pub(crate) fn record_ref_span(
        &self,
        symbol_key: Arc<str>,
        file: &Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
        span: php_ast::Span,
    ) {
        if self.mode != AnalysisMode::Full || !self.record_reference_locations {
            return;
        }
        let (line, col_start) =
            crate::diagnostics::offset_to_line_col(source, span.start, source_map);
        let (line_end, col_end) =
            crate::diagnostics::offset_to_line_col(source, span.end, source_map);
        self.db.record_reference_location(crate::db::RefLoc {
            symbol_key,
            file: file.clone(),
            line,
            col_start,
            col_end: crate::diagnostics::clamp_col_end(line, line_end, col_start, col_end),
        });
    }

    pub(crate) fn constdecl_ref_key(&self, name: &str) -> Arc<str> {
        Arc::from(format!("cnstdecl:{name}"))
    }

    fn check_and_record_type_hint_classes(
        &self,
        hint: &php_ast::owned::TypeHint,
        file: &Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
        all_issues: &mut Vec<Issue>,
        all_symbols: Option<&mut Vec<ResolvedSymbol>>,
    ) {
        check_type_hint_classes(
            hint,
            self.db,
            file,
            source,
            source_map,
            all_issues,
            self.php_version,
        );
        let mut all_symbols = all_symbols;
        for (fqcn, span) in collect_type_hint_class_refs(hint, self.db, file) {
            let class_exists = crate::db::class_exists(self.db, fqcn.as_ref());
            if self.collect_navigation_facts {
                self.navigation_facts.borrow_mut().push(NavigationFact {
                    span,
                    expr_span: None,
                    name: crate::Name::class(fqcn.clone()),
                });
            }
            if self.collect_resolved_navigation_facts && class_exists {
                self.resolved_navigation_facts
                    .borrow_mut()
                    .push(ResolvedNavigationFact {
                        span,
                        expr_span: None,
                        kind: ReferenceKind::ClassReference(fqcn.clone()),
                        resolved_type: crate::symbol::class_token_type(&fqcn),
                    });
            }
            if self.mode == AnalysisMode::Full && self.record_reference_locations {
                let (line, col_start) =
                    crate::diagnostics::offset_to_line_col(source, span.start, source_map);
                let (line_end, col_end) =
                    crate::diagnostics::offset_to_line_col(source, span.end, source_map);
                self.db.record_reference_location(crate::db::RefLoc {
                    symbol_key: self.class_ref_key(fqcn.as_ref()),
                    file: file.clone(),
                    line,
                    col_start,
                    col_end: crate::diagnostics::clamp_col_end(line, line_end, col_start, col_end),
                });
                // Full diagnostics still need reference postings here, but the
                // retained `ResolvedSymbol` payload should only exist on symbol-
                // collecting paths. Targeted navigation during diagnostics-only
                // runs goes through compact facts instead.
                if self.collect_symbols && class_exists {
                    if let Some(symbols) = all_symbols.as_deref_mut() {
                        symbols.push(ResolvedSymbol {
                            file: file.clone(),
                            span,
                            expr_span: None,
                            resolved_type: crate::symbol::class_token_type(&fqcn),
                            kind: ReferenceKind::ClassReference(fqcn),
                        });
                    }
                }
            }
        }
    }

    /// `UndefinedThrowsDocblock`/`cls:` usage for a function or method's
    /// `@throws` docblock tags, attached at `span` (the declaration header —
    /// individual `@throws` tags carry no span of their own). `throws` is
    /// the collector-resolved, already-namespace-resolved list.
    fn check_and_record_throws_classes(
        &self,
        throws: &[Arc<str>],
        span: php_ast::Span,
        file: &Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
        all_issues: &mut Vec<Issue>,
    ) {
        if self.mode != AnalysisMode::Full || !self.record_reference_locations || throws.is_empty()
        {
            return;
        }
        let (line, col_start) =
            crate::diagnostics::offset_to_line_col(source, span.start, source_map);
        let (line_end, col_end) =
            crate::diagnostics::offset_to_line_col(source, span.end, source_map);
        for fqcn in throws {
            if crate::diagnostics::is_docblock_keyword(fqcn.as_ref()) {
                continue;
            }
            if !crate::db::class_exists(self.db, fqcn.as_ref()) {
                all_issues.push(Issue::new(
                    mir_issues::IssueKind::UndefinedThrowsDocblock {
                        name: fqcn.to_string(),
                    },
                    mir_issues::Location {
                        file: file.clone(),
                        line,
                        line_end,
                        col_start,
                        col_end: crate::diagnostics::clamp_col_end(
                            line, line_end, col_start, col_end,
                        ),
                    },
                ));
            } else {
                self.db.record_reference_location(crate::db::RefLoc {
                    symbol_key: Arc::from(format!("cls:{fqcn}")),
                    file: file.clone(),
                    line,
                    col_start,
                    col_end: crate::diagnostics::clamp_col_end(line, line_end, col_start, col_end),
                });
            }
        }
    }
}

mod aggregates;
pub(crate) use deprecated_syntax::check_deprecated_syntax;
pub(crate) mod class_like_plugins;
mod classes;
mod deprecated_syntax;
mod functions;
mod orchestration;
pub(crate) use orchestration::accumulate_class_exists_guard;
mod plugin_hooks;

/// Seed `ctx.var_locations` for function/method parameters using their AST spans.
fn seed_param_locations(
    ctx: &mut crate::flow_state::FlowState,
    ast_params: &[php_ast::owned::Param],
    source: &str,
    source_map: &php_rs_parser::source_map::SourceMap,
) {
    for p in ast_params.iter() {
        let name_str = p.name.as_str().unwrap_or("");
        let name = name_str.trim_start_matches('$');
        let start = crate::parser::skip_leading_attributes(source, p.span.start);
        let (line, col_start) = crate::diagnostics::offset_to_line_col(source, start, source_map);
        let (line_end, col_end) =
            crate::diagnostics::offset_to_line_col(source, p.span.end, source_map);
        ctx.record_var_location(name, line, col_start, line_end, col_end);
        // Promoted properties (`public/protected/private $param`) are implicitly
        // assigned to `$this->prop` by PHP — mark them read so that constructors
        // with an empty body don't trigger UnusedParam.
        if p.modifiers.visibility.is_some() {
            ctx.mark_read(Name::from(name));
        }
    }
}

mod docblock_hint_compat {
    //! Coarse compatibility between a docblock type and a native hint.
    //!
    //! `is_subtype` is too strict for docblock refinement types
    //! (`literal-string`, `pure-callable`, `non-empty-list<...>` …), so the
    //! mismatch check uses PHP type FAMILIES: a docblock atom conflicts with
    //! the hint only when its family has no overlap with any hint family.
    //! Object-vs-object comparisons additionally use `is_subtype`, but only
    //! when every named class is known (unknown names are usually templates).
    use mir_types::{Atomic, Type};

    pub const NULL: u32 = 1;
    pub const BOOL: u32 = 1 << 1;
    pub const INT: u32 = 1 << 2;
    pub const FLOAT: u32 = 1 << 3;
    pub const STRING: u32 = 1 << 4;
    pub const ARRAY: u32 = 1 << 5;
    pub const OBJECT: u32 = 1 << 6;
    pub const CALLABLE: u32 = 1 << 7;
    pub const ALL: u32 = u32::MAX;

    /// Family bits for one atom. `0` means "matches anything" (unknown /
    /// placeholder kinds stay silent).
    pub fn fam(a: &Atomic) -> u32 {
        match a {
            Atomic::TNull => NULL,
            Atomic::TBool | Atomic::TTrue | Atomic::TFalse => BOOL,
            Atomic::TInt
            | Atomic::TLiteralInt(_)
            | Atomic::TIntRange { .. }
            | Atomic::TPositiveInt
            | Atomic::TNegativeInt
            | Atomic::TNonNegativeInt
            | Atomic::TRefinedInt(_) => INT,
            Atomic::TFloat | Atomic::TIntegralFloat | Atomic::TLiteralFloat(..) => FLOAT,
            Atomic::TString
            | Atomic::TLiteralString(_)
            | Atomic::TNonEmptyString
            | Atomic::TNonFalsyString
            | Atomic::TRefinedString { .. }
            | Atomic::TNumericString
            | Atomic::TInterfaceString(_)
            | Atomic::TEnumString
            | Atomic::TTraitString
            | Atomic::TClassString(_) => STRING,
            Atomic::TCallableString => STRING | CALLABLE,
            Atomic::TArray { .. }
            | Atomic::TList { .. }
            | Atomic::TNonEmptyArray { .. }
            | Atomic::TNonEmptyList { .. }
            | Atomic::TKeyedArray { .. } => ARRAY,
            Atomic::TObject
            | Atomic::TObjectShape { .. }
            | Atomic::TNamedObject { .. }
            | Atomic::TSelf { .. }
            | Atomic::TStaticObject { .. }
            | Atomic::TParent { .. } => OBJECT,
            // `associative-array` is an intersection of array types.
            Atomic::TIntersection { parts }
                if parts
                    .iter()
                    .all(|p| p.types.iter().all(|t| fam(t) == ARRAY)) =>
            {
                ARRAY
            }
            Atomic::TIntersection { .. } => OBJECT,
            Atomic::TClosure { .. } => OBJECT | CALLABLE,
            Atomic::TCallable { .. } => CALLABLE | STRING | ARRAY | OBJECT,
            Atomic::TScalar => BOOL | INT | FLOAT | STRING,
            Atomic::TNumeric => INT | FLOAT | STRING,
            Atomic::TNever => 0, // never ⊆ everything
            _ => 0,              // mixed / templates / conditional / unknown
        }
    }

    /// What a HINT atom accepts — slightly wider than its own family
    /// (PHP coerces int → float; a `callable` hint takes strings, arrays
    /// and invokable objects).
    fn hint_mask(a: &Atomic) -> u32 {
        match a {
            Atomic::TMixed => ALL,
            Atomic::TFloat | Atomic::TIntegralFloat => FLOAT | INT,
            Atomic::TCallable { .. } | Atomic::TCallableString => {
                CALLABLE | STRING | ARRAY | OBJECT
            }
            // `object` hint takes any object incl. closures.
            Atomic::TObject | Atomic::TObjectShape { .. } => OBJECT | CALLABLE,
            other => {
                let f = fam(other);
                if f == 0 {
                    ALL
                } else {
                    f
                }
            }
        }
    }

    pub fn hint_accepts_mask(hint: &Type) -> u32 {
        hint.types.iter().fold(0, |acc, a| acc | hint_mask(a))
    }
}

/// Coarse PHP type family bits present in `ty` (see [`docblock_hint_compat`]).
/// `0` means "nothing closed enough to reason about" (mixed/template/
/// conditional/etc.) — callers must treat that as "unknown", not as
/// "disjoint from everything".
pub(crate) fn type_family_mask(ty: &mir_types::Type) -> u32 {
    ty.types
        .iter()
        .fold(0, |acc, a| acc | docblock_hint_compat::fam(a))
}

/// When the stored return type came from a docblock that conflicts with the
/// native return-type hint, resolve it against the hint for BODY STATEMENT
/// CHECKING (e.g. `InvalidReturnType` on a `return` statement) instead of
/// trusting the docblock outright — PHP enforces the native hint at runtime,
/// so it's the ground truth regardless of what the docblock claims. Returns
/// the stored type unchanged when there's no conflict (or no native hint to
/// conflict with).
///
/// Deliberately does NOT change what's stored on the function/method
/// definition itself — `MismatchingDocblockReturnType` needs the raw,
/// unfiltered docblock value to report the contradiction to the user, so
/// this correction is applied only at the body-checking call site.
pub(crate) fn return_ty_for_body_check(
    db: &dyn crate::db::MirDatabase,
    file: &str,
    return_ty: Option<mir_types::Type>,
    native_hint: Option<&php_ast::owned::TypeHint>,
    self_fqcn: Option<&str>,
) -> Option<mir_types::Type> {
    let doc_ty = return_ty?;
    if !doc_ty.from_docblock {
        return Some(doc_ty);
    }
    let Some(hint) = native_hint else {
        return Some(doc_ty);
    };
    let hint_ty = crate::expr::helpers::resolve_named_objects_in_union_native(
        crate::parser::type_from_hint_owned(hint, self_fqcn),
        db,
        file,
    );
    if hint_ty.is_mixed() {
        return Some(doc_ty);
    }
    if crate::collector::docblock_contradicts_native(&hint_ty, &doc_ty) {
        return Some(hint_ty);
    }
    Some(crate::collector::resolve_docblock_scalar_conflict(
        &hint_ty, doc_ty,
    ))
}

/// Whether the docblock type CONTRADICTS the native hint (vs merely refining
/// it). See [`docblock_hint_compat`] for the family model.
fn docblock_conflicts_with_hint(
    db: &dyn crate::db::MirDatabase,
    doc_ty: &mir_types::Type,
    hint_ty: &mir_types::Type,
) -> bool {
    use docblock_hint_compat as fc;
    use mir_types::Atomic;

    // A nullable native hint (`?T`) not reflected in the docblock is itself a
    // contradiction, the mirror image of the family check below: the hint
    // (PHP's enforced ground truth) allows null, but the docblock promises a
    // value that never is — e.g. `@param string $x` on a `?string $x`
    // parameter. Checked before the mask/family logic, which only catches a
    // docblock claiming something the hint DISALLOWS, not the hint allowing
    // MORE than the docblock promises.
    //
    // Skipped when the docblock side has an unresolvable named-object atom
    // (the same "unknown refinement" case the family check below stays
    // silent on) — a `@psalm-type` alias name like `MaybeUser` isn't
    // expanded here, so it may already include `null` internally even
    // though the raw atom doesn't literally contain `TNull`.
    let doc_has_unresolved_object = doc_ty.types.iter().any(|a| {
        fc::fam(a) == fc::OBJECT
            && matches!(a, Atomic::TNamedObject { fqcn, .. }
                if crate::db::find_class_like(db, crate::db::Fqcn::interned(db, *fqcn)).is_none())
    });
    if hint_ty.types.iter().any(|a| matches!(a, Atomic::TNull))
        && !doc_ty.types.iter().any(|a| matches!(a, Atomic::TNull))
        && !doc_has_unresolved_object
    {
        return true;
    }

    let mask = fc::hint_accepts_mask(hint_ty);
    if doc_ty.types.iter().any(|a| {
        let fa = fc::fam(a);
        // Docblock refinement types the parser doesn't model become bare
        // named objects ("literal-string", "non-falsy-string", `C::class`
        // constant refs) — an OBJECT-family atom only counts when the class
        // actually exists, otherwise it is an unknown refinement: stay silent.
        if fa == fc::OBJECT {
            if let Atomic::TNamedObject { fqcn, .. } = a {
                if crate::db::find_class_like(db, crate::db::Fqcn::interned(db, *fqcn)).is_none() {
                    return false;
                }
            }
        }
        fa != 0 && fa & mask == 0
    }) {
        return true;
    }

    // Object-vs-object precision: both sides purely class types with every
    // name known → inheritance-aware subtype check (catches `A&C` vs `A&B`).
    // Unknown names are usually unresolved templates — stay silent.
    fn collect_names(t: &mir_types::Type, out: &mut Vec<mir_types::Name>) -> bool {
        for a in &t.types {
            match a {
                Atomic::TNamedObject { fqcn, type_params } if type_params.is_empty() => {
                    out.push(*fqcn)
                }
                Atomic::TIntersection { parts } => {
                    for p in parts.iter() {
                        if !collect_names(p, out) {
                            return false;
                        }
                    }
                }
                _ => return false,
            }
        }
        true
    }
    let mut names = Vec::new();
    if !doc_ty.types.is_empty()
        && !hint_ty.types.is_empty()
        && collect_names(doc_ty, &mut names)
        && collect_names(hint_ty, &mut names)
        && names
            .iter()
            .all(|n| crate::db::find_class_like(db, crate::db::Fqcn::interned(db, *n)).is_some())
    {
        return !crate::subtype::is_subtype(db, doc_ty, hint_ty);
    }
    false
}

/// Whether a docblock type still contains placeholders that cannot be
/// compared against a native hint here: template params, self/static/parent,
/// conditional types, or bare names matching a declared template.
fn docblock_type_unresolvable(ty: &mir_types::Type, template_names: &[&str]) -> bool {
    ty.types.iter().any(|a| match a {
        mir_types::Atomic::TTemplateParam { .. }
        | mir_types::Atomic::TSelf { .. }
        | mir_types::Atomic::TStaticObject { .. }
        | mir_types::Atomic::TParent { .. }
        | mir_types::Atomic::TConditional { .. } => true,
        mir_types::Atomic::TNamedObject { fqcn, type_params } => {
            (type_params.is_empty()
                && !fqcn.contains('\\')
                && (template_names.contains(&fqcn.as_str())
                    || fqcn.as_str().eq_ignore_ascii_case("static")
                    || fqcn.as_str().eq_ignore_ascii_case("self")))
                || !type_params.is_empty()
        }
        _ => false,
    })
}

/// A parameter whose `@param` names only unknown classes keeps its native class hint instead.
fn keep_native_class_hints(
    ctx: &mut crate::flow_state::FlowState,
    ast_params: &[php_ast::owned::Param],
    db: &dyn crate::db::MirDatabase,
    file: &str,
) {
    for p in ast_params {
        let (Some(name), Some(hint)) = (p.name.as_str(), p.type_hint.as_ref()) else {
            continue;
        };
        let Some(native) = crate::taint::named_type(hint) else {
            continue;
        };
        let native = crate::ast_ext::resolve_ast_name(native, db, file);
        let native = native.trim_start_matches('\\');
        let known = |class: &str| {
            crate::db::find_class_like_ref(db, crate::db::Fqcn::from_str(db, class)).is_some()
        };
        if native.is_empty() || !known(native) {
            continue;
        }
        let ty = ctx.get_var(name);
        let mut classes = ty.types.iter().filter_map(|a| match a {
            mir_types::Atomic::TNamedObject { fqcn, .. } => Some(fqcn),
            _ => None,
        });
        let only_unknown_classes = ty.from_docblock
            && ty.types.iter().all(|a| {
                matches!(
                    a,
                    mir_types::Atomic::TNamedObject { .. } | mir_types::Atomic::TNull
                )
            })
            && classes.clone().next().is_some()
            && classes.all(|class| !class.contains("::") && !known(class.as_str()));
        if !only_unknown_classes {
            continue;
        }
        let mut native_ty = Type::single(mir_types::Atomic::TNamedObject {
            fqcn: mir_types::Name::from(native),
            type_params: Arc::from([]),
        });
        if ty.is_nullable() {
            native_ty.add_type(mir_types::Atomic::TNull);
        }
        ctx.set_var(name, native_ty);
    }
}

/// Push one `Variable` symbol per parameter declaration into `all_symbols`.
/// Called immediately after [`seed_param_locations`] at every function/method body entry.
#[allow(clippy::too_many_arguments)]
fn record_param_symbols(
    all_symbols: Option<&mut Vec<ResolvedSymbol>>,
    file: &Arc<str>,
    ast_params: &[php_ast::owned::Param],
    ctx: &crate::flow_state::FlowState,
    collect_symbols: bool,
    capture_symbol_types: bool,
    codebase_symbols_only: bool,
) {
    use crate::symbol::ReferenceKind;
    if !collect_symbols || codebase_symbols_only {
        return;
    }
    let Some(all_symbols) = all_symbols else {
        return;
    };
    for p in ast_params {
        let Some(raw) = p.name.as_str() else {
            continue;
        };
        let bare = raw.trim_start_matches('$');
        let span = p.name.span;
        let ty = ctx.get_var(bare);
        all_symbols.push(ResolvedSymbol {
            file: file.clone(),
            span,
            expr_span: None,
            kind: ReferenceKind::Variable(Arc::from(bare)),
            resolved_type: if capture_symbol_types {
                ty
            } else {
                Type::mixed()
            },
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn check_use_decl_casing(
    use_decl: &php_ast::owned::UseDecl,
    db: &dyn crate::db::MirDatabase,
    file: &std::sync::Arc<str>,
    source: &str,
    source_map: &php_rs_parser::source_map::SourceMap,
    all_issues: &mut Vec<Issue>,
    mut all_symbols: Option<&mut Vec<ResolvedSymbol>>,
    mut navigation_facts: Option<&mut Vec<NavigationFact>>,
    mut resolved_navigation_facts: Option<&mut Vec<ResolvedNavigationFact>>,
    collect_symbols: bool,
    is_full: bool,
    record_reference_locations: bool,
) {
    use php_ast::ast::UseKind;
    for item in use_decl.uses.iter() {
        let effective_kind = item.kind.unwrap_or(use_decl.kind);
        let full_name = item.name.join_parts();
        if full_name.is_empty() {
            continue;
        }
        let (line, col_start) =
            crate::diagnostics::offset_to_line_col(source, item.span.start, source_map);
        let (line_end, col_end) =
            crate::diagnostics::offset_to_line_col(source, item.span.end, source_map);
        let loc = mir_issues::Location {
            file: file.clone(),
            line,
            line_end,
            col_start,
            col_end: crate::diagnostics::clamp_col_end(line, line_end, col_start, col_end),
        };
        // Recorded under a `use:`-prefixed key distinct from the plain
        // `cls:`/`fn:`/`gcnst:` postings a real usage would write — so a
        // future index-based rename can also find/update the import line,
        // while plain find-references and dead-code "is this ever used"
        // checks (which only ever look up the unprefixed key) stay blind to
        // it, preserving the "an import alone isn't a usage" invariant below.
        let record_use_posting = |db: &dyn crate::db::MirDatabase, name: crate::Name| {
            if !is_full || !record_reference_locations {
                return;
            }
            db.record_reference_location(crate::db::RefLoc {
                symbol_key: Arc::from(format!("use:{}", name.codebase_key())),
                file: file.clone(),
                line,
                col_start,
                col_end,
            });
        };
        match effective_kind {
            UseKind::Normal => {
                let here = crate::db::Fqcn::from_str(db, &full_name);
                if let Some(class) = crate::db::find_class_like(db, here) {
                    if let Some((used, canonical_str)) =
                        crate::fqcn_case_mismatch(&full_name, class.fqcn().as_ref())
                    {
                        all_issues.push(mir_issues::Issue::new(
                            mir_issues::IssueKind::WrongCaseClass {
                                used,
                                canonical: canonical_str,
                            },
                            loc,
                        ));
                    }
                    let fqcn: Arc<str> = Arc::from(class.fqcn().as_ref());
                    record_use_posting(db, crate::Name::class(fqcn.clone()));
                    // Without this, the import's own name token was a dead zone for
                    // hover/go-to-definition — a developer would reasonably expect
                    // to jump straight to the class from its `use` statement. Only
                    // the symbol is recorded (not a `cls:` ref): an import alone
                    // deliberately does not count as a usage (no UnusedImport check
                    // exists), so this must not affect UnusedClass.
                    if let Some(facts) = navigation_facts.as_deref_mut() {
                        facts.push(NavigationFact {
                            span: item.span,
                            expr_span: None,
                            name: crate::Name::class(fqcn.clone()),
                        });
                    }
                    if let Some(facts) = resolved_navigation_facts.as_deref_mut() {
                        facts.push(ResolvedNavigationFact {
                            span: item.span,
                            expr_span: None,
                            kind: ReferenceKind::UseImport(Box::new(
                                ReferenceKind::ClassReference(fqcn.clone()),
                            )),
                            resolved_type: crate::symbol::class_token_type(&fqcn),
                        });
                    }
                    if collect_symbols {
                        if let Some(symbols) = all_symbols.as_deref_mut() {
                            symbols.push(ResolvedSymbol {
                                file: file.clone(),
                                span: item.span,
                                expr_span: None,
                                resolved_type: crate::symbol::class_token_type(&fqcn),
                                kind: ReferenceKind::UseImport(Box::new(
                                    ReferenceKind::ClassReference(fqcn),
                                )),
                            });
                        }
                    }
                } else {
                    // Unresolvable target (not yet loaded, vendor-only, or
                    // genuinely missing): key the posting by the written FQN
                    // so an index-based rename still finds/updates the import
                    // line — the same written name a rename query resolves
                    // through this file's imports.
                    let name = crate::Name::class(full_name.as_str());
                    record_use_posting(db, name.clone());
                    push_unresolved_import_fact(navigation_facts.as_deref_mut(), item.span, name);
                }
            }
            UseKind::Function => {
                let here = crate::db::Fqcn::from_str(db, &full_name);
                if let Some(func) = crate::db::find_function(db, here) {
                    if let Some((used, canonical_str)) =
                        crate::fqcn_case_mismatch(&full_name, func.fqn.as_ref())
                    {
                        all_issues.push(mir_issues::Issue::new(
                            mir_issues::IssueKind::WrongCaseFunction {
                                used,
                                canonical: canonical_str,
                            },
                            loc,
                        ));
                    }
                    record_use_posting(db, crate::Name::function(func.fqn.clone()));
                    // Same dead-zone fix as UseKind::Normal above, for `use function`.
                    if let Some(facts) = navigation_facts.as_deref_mut() {
                        facts.push(NavigationFact {
                            span: item.span,
                            expr_span: None,
                            name: crate::Name::function(func.fqn.clone()),
                        });
                    }
                    if let Some(facts) = resolved_navigation_facts.as_deref_mut() {
                        facts.push(ResolvedNavigationFact {
                            span: item.span,
                            expr_span: None,
                            kind: ReferenceKind::UseImport(Box::new(ReferenceKind::FunctionCall(
                                func.fqn.clone(),
                            ))),
                            resolved_type: func
                                .return_type
                                .as_deref()
                                .cloned()
                                .unwrap_or_else(Type::mixed),
                        });
                    }
                    if collect_symbols {
                        if let Some(symbols) = all_symbols.as_deref_mut() {
                            symbols.push(ResolvedSymbol {
                                file: file.clone(),
                                span: item.span,
                                expr_span: None,
                                kind: ReferenceKind::UseImport(Box::new(
                                    ReferenceKind::FunctionCall(func.fqn.clone()),
                                )),
                                resolved_type: func
                                    .return_type
                                    .as_deref()
                                    .cloned()
                                    .unwrap_or_else(Type::mixed),
                            });
                        }
                    }
                } else {
                    // See the UseKind::Normal miss arm.
                    let name = crate::Name::function(full_name.as_str());
                    record_use_posting(db, name.clone());
                    push_unresolved_import_fact(navigation_facts.as_deref_mut(), item.span, name);
                }
            }
            UseKind::Const => {
                let here = crate::db::Fqcn::from_str(db, &full_name);
                if let Some(ty) = crate::db::find_global_constant(db, here) {
                    let fqn: Arc<str> = Arc::from(full_name.as_str());
                    record_use_posting(db, crate::Name::global_constant(fqn.clone()));
                    // Same dead-zone fix as UseKind::Normal/Function above, for `use const`.
                    if let Some(facts) = navigation_facts.as_deref_mut() {
                        facts.push(NavigationFact {
                            span: item.span,
                            expr_span: None,
                            name: crate::Name::global_constant(fqn.clone()),
                        });
                    }
                    if let Some(facts) = resolved_navigation_facts.as_deref_mut() {
                        facts.push(ResolvedNavigationFact {
                            span: item.span,
                            expr_span: None,
                            kind: ReferenceKind::UseImport(Box::new(
                                ReferenceKind::GlobalConstant(fqn.clone()),
                            )),
                            resolved_type: (*ty).clone(),
                        });
                    }
                    if collect_symbols {
                        if let Some(symbols) = all_symbols.as_deref_mut() {
                            symbols.push(ResolvedSymbol {
                                file: file.clone(),
                                span: item.span,
                                expr_span: None,
                                kind: ReferenceKind::UseImport(Box::new(
                                    ReferenceKind::GlobalConstant(fqn),
                                )),
                                resolved_type: (*ty).clone(),
                            });
                        }
                    }
                } else {
                    // See the UseKind::Normal miss arm.
                    let name = crate::Name::global_constant(full_name.as_str());
                    record_use_posting(db, name.clone());
                    push_unresolved_import_fact(navigation_facts.as_deref_mut(), item.span, name);
                }
            }
            _ => {}
        }
    }
}

/// Lets `name_at` identify an import whose target isn't indexed, so
/// references/rename still work from the `use` line.
fn push_unresolved_import_fact(
    facts: Option<&mut Vec<NavigationFact>>,
    span: php_ast::Span,
    name: crate::Name,
) {
    if let Some(facts) = facts {
        facts.push(NavigationFact {
            span,
            expr_span: None,
            name,
        });
    }
}

/// Returns `true` if `stmts` contains any `yield` expression at any depth,
/// NOT descending into nested function/closure/arrow-function bodies (those
/// are separate generators with their own contexts).
pub(crate) fn body_has_yield(stmts: &[php_ast::owned::Stmt]) -> bool {
    use php_ast::owned::visitor::OwnedVisitor;
    use php_ast::owned::{ExprKind, StmtKind};
    use std::ops::ControlFlow;

    struct YieldFinder;

    impl OwnedVisitor for YieldFinder {
        type Break = ();

        fn visit_stmt(&mut self, stmt: &php_ast::owned::Stmt) -> ControlFlow<()> {
            match &stmt.kind {
                // These are separate declaration scopes — don't descend.
                StmtKind::Function(_)
                | StmtKind::Class(_)
                | StmtKind::Interface(_)
                | StmtKind::Trait(_)
                | StmtKind::Enum(_) => ControlFlow::Continue(()),
                _ => crate::recursion::walk_stmt(self, stmt),
            }
        }

        fn visit_expr(&mut self, expr: &php_ast::owned::Expr) -> ControlFlow<()> {
            match &expr.kind {
                ExprKind::Yield(_) => ControlFlow::Break(()),
                // Closures, arrow functions and anonymous class methods are separate function scopes.
                ExprKind::Closure(_) | ExprKind::ArrowFunction(_) | ExprKind::AnonymousClass(_) => {
                    ControlFlow::Continue(())
                }
                _ => crate::recursion::walk_expr(self, expr),
            }
        }
    }

    let mut finder = YieldFinder;
    for stmt in stmts {
        if finder.visit_stmt(stmt).is_break() {
            return true;
        }
    }
    false
}

/// `body_diverges` is the enclosing `FlowState::diverges` right after the body
/// finished analysis: when true, every path through the body already exited
/// via `throw`/`exit`/an infinite loop, so falling off the end is
/// unreachable — the call-site value is `never` (bottom), not `void`. A
/// function with no `return` statement that instead just runs to completion
/// (the ordinary "no explicit return" case) still gets `void`.
pub fn merge_return_types(return_types: &[Type], body_diverges: bool) -> Type {
    if return_types.is_empty() {
        let atom = if body_diverges {
            mir_types::Atomic::TNever
        } else {
            mir_types::Atomic::TVoid
        };
        return Type::single(atom);
    }
    return_types.iter().fold(Type::empty(), |mut acc, t| {
        acc.merge_with(t);
        acc
    })
}

/// Build a generator function's inferred return type as
/// `Generator<TKey, TValue, TSend, TReturn>` from every `yield`/`yield from`
/// site's `(key, value)` contribution plus the merged type of its `return`
/// statements (`TReturn`; `void` when there are none). `TSend` is always
/// `mixed` — mir does not infer it from how a yielded value is subsequently
/// used. Callers gate this on the body actually containing a `yield`
/// (`FlowState::is_generator`); an empty `yielded` never reaches here.
pub fn build_generator_return_type(yielded: &[(Type, Type)], return_ty: Type) -> Type {
    let mut key_ty = Type::empty();
    let mut value_ty = Type::empty();
    for (k, v) in yielded {
        key_ty.merge_with(k);
        value_ty.merge_with(v);
    }
    if key_ty.types.is_empty() {
        key_ty = Type::mixed();
    }
    if value_ty.types.is_empty() {
        value_ty = Type::mixed();
    }
    Type::single(mir_types::Atomic::TNamedObject {
        fqcn: Name::from("Generator"),
        type_params: mir_types::union::vec_to_type_params(vec![
            key_ty,
            value_ty,
            Type::mixed(),
            return_ty,
        ]),
    })
}
