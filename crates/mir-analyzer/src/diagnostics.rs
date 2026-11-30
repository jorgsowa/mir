use crate::ast_ext::NameResolveExt as _;
use std::sync::Arc;

use crate::db::{class_exists, MirDatabase};
use crate::php_version::PhpVersion;
use crate::symbol::{NavigationFact, ReferenceKind, ResolvedNavigationFact, ResolvedSymbol};

// ---------------------------------------------------------------------------
// Stored-location → Issue Location passthrough
// ---------------------------------------------------------------------------

/// Convert a stored `mir_types::Location` reference into an `Issue` `Location`,
/// passing all fields through unchanged.  Use this for diagnostics whose stored
/// span is already tight (property, method, function declarations).
/// For class-level spans that cover the entire body, use the clamping logic in
/// `class.rs::issue_location` instead.
pub(crate) fn storage_loc_to_location(loc: Option<&mir_types::Location>) -> mir_issues::Location {
    match loc {
        Some(l) => mir_issues::Location {
            file: l.file.clone(),
            line: l.line,
            line_end: l.line_end,
            col_start: l.col_start,
            col_end: l.col_end,
        },
        None => mir_issues::Location {
            file: Arc::from("<unknown>"),
            line: 1,
            line_end: 1,
            col_start: 0,
            col_end: 1,
        },
    }
}

// ---------------------------------------------------------------------------
// Offset to char-count column conversion (1-indexed)
// ---------------------------------------------------------------------------

pub(crate) fn offset_to_line_col(
    source: &str,
    offset: u32,
    source_map: &php_rs_parser::source_map::SourceMap,
) -> (u32, u16) {
    let lc = source_map.offset_to_line_col(offset);
    let line = lc.line + 1;

    // The map splits lines on `\n` like PHP, so `lc.col` is the byte column
    // and the line starts that many bytes back; no need to rescan for it.
    let byte_offset = offset as usize;
    let line_start_byte = byte_offset - lc.col as usize;

    let col = source[line_start_byte..byte_offset].chars().count() as u16;

    (line, col)
}

/// Widen a same-line span by at least one column so a genuinely zero-width
/// span (e.g. `start == end`) still renders as a visible range. Must NOT be
/// applied across lines: `col_start`/`col_end` are columns on different lines
/// there, so comparing them is meaningless — taking their max produces a
/// nonsensical column past the end of `line_end`'s actual content.
pub(crate) fn clamp_col_end(line: u32, line_end: u32, col_start: u16, col_end: u16) -> u16 {
    if line == line_end {
        col_end.max(col_start.saturating_add(1))
    } else {
        col_end
    }
}

// ---------------------------------------------------------------------------
// Type-hint class existence checker
// ---------------------------------------------------------------------------

pub(crate) fn check_type_hint_classes(
    hint: &php_ast::owned::TypeHint,
    db: &dyn MirDatabase,
    file: &Arc<str>,
    source: &str,
    source_map: &php_rs_parser::source_map::SourceMap,
    issues: &mut Vec<mir_issues::Issue>,
    php_version: PhpVersion,
) {
    use php_ast::owned::TypeHintKind;
    match &hint.kind {
        TypeHintKind::Named(name) => {
            let name_str = crate::parser::name_to_string_owned(name);
            let mixed_class =
                php_version < PhpVersion::new(8, 0) && name_str.eq_ignore_ascii_case("mixed");
            if name_str.eq_ignore_ascii_case("resource") {
                let resolved = crate::ast_ext::resolve_ast_name(name, db, file.as_ref());
                if !class_exists(db, &resolved) {
                    let (line, col_start) = offset_to_line_col(source, hint.span.start, source_map);
                    let (line_end, col_end) = offset_to_line_col(source, hint.span.end, source_map);
                    issues.push(
                        mir_issues::Issue::new(
                            mir_issues::IssueKind::NativeResourceType { class: resolved },
                            mir_issues::Location {
                                file: file.clone(),
                                line,
                                line_end,
                                col_start,
                                col_end: clamp_col_end(line, line_end, col_start, col_end),
                            },
                        )
                        .with_snippet(
                            crate::parser::span_text(source, hint.span).unwrap_or_default(),
                        ),
                    );
                }
                return;
            }
            if is_pseudo_type(&name_str) && !mixed_class {
                return;
            }
            let resolved = crate::ast_ext::resolve_ast_name(name, db, file.as_ref());
            if !class_exists(db, &resolved) {
                // Soft-fallback: build-time stub index recognises this class
                // as a PHP built-in → assume lazy-stub timing rather than
                // user error. See call/function.rs for the parallel path.
                // However, don't suppress if the class is version-filtered.
                if let Some(stub_path) = crate::stubs::stub_path_for_class(&resolved) {
                    if let Some(stub_src) = crate::stubs::stub_content_for_path(stub_path) {
                        if let Some(docblock_text) =
                            crate::call::extract_class_docblock(stub_src, &resolved)
                        {
                            let doc = crate::parser::DocblockParser::parse(docblock_text);
                            if php_version
                                .includes_symbol(doc.since.as_deref(), doc.removed.as_deref())
                            {
                                return;
                            }
                        } else {
                            return;
                        }
                    }
                }
                let (line, col_start) = offset_to_line_col(source, hint.span.start, source_map);
                let (line_end, col_end) = if hint.span.start < hint.span.end {
                    let (end_line, end_col) = offset_to_line_col(source, hint.span.end, source_map);
                    (end_line, end_col)
                } else {
                    (line, col_start)
                };
                issues.push(
                    mir_issues::Issue::new(
                        mir_issues::IssueKind::UndefinedClass { name: resolved },
                        mir_issues::Location {
                            file: file.clone(),
                            line,
                            line_end,
                            col_start,
                            col_end: clamp_col_end(line, line_end, col_start, col_end),
                        },
                    )
                    .with_snippet(crate::parser::span_text(source, hint.span).unwrap_or_default()),
                );
            } else {
                // Class exists — check for wrong case and deprecation
                let here = crate::db::Fqcn::from_str(db, resolved.as_str());
                if let Some(class) = crate::db::find_class_like(db, here) {
                    if let Some((used, canonical_str)) =
                        crate::fqcn_case_mismatch(&name_str, class.fqcn().as_ref())
                    {
                        let (line, col_start) =
                            offset_to_line_col(source, hint.span.start, source_map);
                        let (line_end, col_end) = if hint.span.start < hint.span.end {
                            offset_to_line_col(source, hint.span.end, source_map)
                        } else {
                            (line, col_start)
                        };
                        issues.push(mir_issues::Issue::new(
                            mir_issues::IssueKind::WrongCaseClass {
                                used,
                                canonical: canonical_str,
                            },
                            mir_issues::Location {
                                file: file.clone(),
                                line,
                                line_end,
                                col_start,
                                col_end: clamp_col_end(line, line_end, col_start, col_end),
                            },
                        ));
                    }
                    if let Some(msg) = class.deprecated() {
                        let (line, col_start) =
                            offset_to_line_col(source, hint.span.start, source_map);
                        let (line_end, col_end) = if hint.span.start < hint.span.end {
                            offset_to_line_col(source, hint.span.end, source_map)
                        } else {
                            (line, col_start)
                        };
                        issues.push(mir_issues::Issue::new(
                            mir_issues::IssueKind::DeprecatedClass {
                                name: resolved,
                                message: Some(msg.clone()).filter(|m| !m.is_empty()),
                            },
                            mir_issues::Location {
                                file: file.clone(),
                                line,
                                line_end,
                                col_start,
                                col_end: clamp_col_end(line, line_end, col_start, col_end),
                            },
                        ));
                    }
                }
            }
        }
        TypeHintKind::Nullable(inner) => {
            check_type_hint_classes(inner, db, file, source, source_map, issues, php_version);
        }
        TypeHintKind::Union(parts) | TypeHintKind::Intersection(parts) => {
            for part in parts.iter() {
                check_type_hint_classes(part, db, file, source, source_map, issues, php_version);
            }
        }
        TypeHintKind::Keyword(_, _) => {}
        _ => {}
    }
}

/// Collect all resolved Named class FQCNs referenced in a type hint, regardless
/// of whether those classes exist. Used to record dependency edges even for
/// classes that are defined (not just missing ones).
pub(crate) fn collect_type_hint_class_refs(
    hint: &php_ast::owned::TypeHint,
    db: &dyn MirDatabase,
    file: &Arc<str>,
) -> Vec<(Arc<str>, php_ast::Span)> {
    let mut out = Vec::new();
    collect_type_hint_class_refs_inner(hint, db, file, &mut out);
    out
}

fn collect_type_hint_class_refs_inner(
    hint: &php_ast::owned::TypeHint,
    db: &dyn MirDatabase,
    file: &Arc<str>,
    out: &mut Vec<(Arc<str>, php_ast::Span)>,
) {
    use php_ast::owned::TypeHintKind;
    match &hint.kind {
        TypeHintKind::Named(name) => {
            let name_str = crate::parser::name_to_string_owned(name);
            if is_pseudo_type(&name_str) {
                return;
            }
            let resolved = crate::ast_ext::resolve_ast_name(name, db, file.as_ref());
            out.push((Arc::from(resolved.as_str()), hint.span));
        }
        TypeHintKind::Nullable(inner) => {
            collect_type_hint_class_refs_inner(inner, db, file, out);
        }
        TypeHintKind::Union(parts) | TypeHintKind::Intersection(parts) => {
            for part in parts.iter() {
                collect_type_hint_class_refs_inner(part, db, file, out);
            }
        }
        TypeHintKind::Keyword(_, _) => {}
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn check_name_class(
    name: &php_ast::owned::Name,
    db: &dyn MirDatabase,
    file: &Arc<str>,
    source: &str,
    source_map: &php_rs_parser::source_map::SourceMap,
    issues: &mut Vec<mir_issues::Issue>,
    php_version: PhpVersion,
    record_refs: bool,
    symbols: Option<&mut Vec<ResolvedSymbol>>,
    resolved_navigation_facts: Option<&mut Vec<ResolvedNavigationFact>>,
) {
    check_name_class_with_context(
        name,
        db,
        file,
        source,
        source_map,
        issues,
        php_version,
        false,
        record_refs,
        symbols,
        None,
        resolved_navigation_facts,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn check_name_class_for_extends(
    name: &php_ast::owned::Name,
    db: &dyn MirDatabase,
    file: &Arc<str>,
    source: &str,
    source_map: &php_rs_parser::source_map::SourceMap,
    issues: &mut Vec<mir_issues::Issue>,
    php_version: PhpVersion,
    record_refs: bool,
    symbols: Option<&mut Vec<ResolvedSymbol>>,
    navigation_facts: Option<&mut Vec<NavigationFact>>,
    resolved_navigation_facts: Option<&mut Vec<ResolvedNavigationFact>>,
) {
    check_name_class_with_context(
        name,
        db,
        file,
        source,
        source_map,
        issues,
        php_version,
        true,
        record_refs,
        symbols,
        navigation_facts,
        resolved_navigation_facts,
    );
}

#[allow(clippy::too_many_arguments)]
fn check_name_class_with_context(
    name: &php_ast::owned::Name,
    db: &dyn MirDatabase,
    file: &Arc<str>,
    source: &str,
    source_map: &php_rs_parser::source_map::SourceMap,
    issues: &mut Vec<mir_issues::Issue>,
    php_version: PhpVersion,
    is_extends: bool,
    record_refs: bool,
    symbols: Option<&mut Vec<ResolvedSymbol>>,
    navigation_facts: Option<&mut Vec<NavigationFact>>,
    resolved_navigation_facts: Option<&mut Vec<ResolvedNavigationFact>>,
) {
    let resolved = crate::ast_ext::resolve_ast_name(name, db, file.as_ref());
    if !class_exists(db, &resolved) {
        // Soft-fallback: see call/function.rs for the rationale.
        // However, don't suppress if the class is version-filtered.
        if let Some(stub_path) = crate::stubs::stub_path_for_class(&resolved) {
            if let Some(stub_src) = crate::stubs::stub_content_for_path(stub_path) {
                if let Some(docblock_text) =
                    crate::call::extract_class_docblock(stub_src, &resolved)
                {
                    let doc = crate::parser::DocblockParser::parse(docblock_text);
                    if php_version.includes_symbol(doc.since.as_deref(), doc.removed.as_deref()) {
                        return;
                    }
                } else {
                    return;
                }
            }
        }
        let span = name.span;
        let (line, col_start) = offset_to_line_col(source, span.start, source_map);
        let (line_end, col_end) = offset_to_line_col(source, span.end, source_map);
        issues.push(
            mir_issues::Issue::new(
                mir_issues::IssueKind::UndefinedClass { name: resolved },
                mir_issues::Location {
                    file: file.clone(),
                    line,
                    line_end,
                    col_start,
                    col_end: clamp_col_end(line, line_end, col_start, col_end),
                },
            )
            .with_snippet(crate::parser::span_text(source, span).unwrap_or_default()),
        );
        return;
    }

    let span = name.span;
    if record_refs {
        let (line, col_start) = offset_to_line_col(source, span.start, source_map);
        let (line_end, col_end) = offset_to_line_col(source, span.end, source_map);
        db.record_reference_location(crate::db::RefLoc {
            symbol_key: Arc::from(format!("cls:{resolved}")),
            file: file.clone(),
            line,
            col_start,
            col_end: clamp_col_end(line, line_end, col_start, col_end),
        });
    }
    // Hover / go-to-definition on the extends/implements class-name token
    // itself, matching every other class-name usage site (type hints,
    // `new`, `instanceof`, use-imports). Keep this independent from
    // reference-posting so the compact navigation path still resolves.
    if let Some(facts) = navigation_facts {
        facts.push(NavigationFact {
            span,
            expr_span: None,
            name: crate::Name::class(Arc::from(resolved.as_str())),
        });
    }
    if let Some(facts) = resolved_navigation_facts {
        facts.push(ResolvedNavigationFact {
            span,
            expr_span: None,
            kind: ReferenceKind::ClassReference(Arc::from(resolved.as_str())),
            resolved_type: crate::symbol::class_token_type(&resolved),
        });
    }
    if let Some(symbols) = symbols {
        symbols.push(ResolvedSymbol {
            file: file.clone(),
            span,
            expr_span: None,
            kind: ReferenceKind::ClassReference(Arc::from(resolved.as_str())),
            resolved_type: crate::symbol::class_token_type(&resolved),
        });
    }

    // Check if extending an interface
    if is_extends {
        let here = crate::db::Fqcn::from_str(db, resolved.as_str());
        let is_iface = crate::db::find_class_like(db, here)
            .map(|c| c.is_interface())
            .unwrap_or(false);
        if is_iface {
            {
                let span = name.span;
                let (line, col_start) = offset_to_line_col(source, span.start, source_map);
                let (line_end, col_end) = offset_to_line_col(source, span.end, source_map);
                issues.push(
                    mir_issues::Issue::new(
                        mir_issues::IssueKind::UndefinedClass { name: resolved },
                        mir_issues::Location {
                            file: file.clone(),
                            line,
                            line_end,
                            col_start,
                            col_end: clamp_col_end(line, line_end, col_start, col_end),
                        },
                    )
                    .with_snippet(crate::parser::span_text(source, span).unwrap_or_default()),
                );
            }
        }
    }
}

/// What declares an `implements` (or interface `extends`) list, for PHP's checks on it.
#[derive(Clone, Copy)]
pub(crate) enum InterfaceListOwner {
    Class,
    Interface,
    Enum { backed: bool },
}

/// PHP's compile-time checks on an interface list: only interfaces, none twice (an enum
/// already implements `UnitEnum`, and `BackedEnum` when backed), `UnitEnum` /
/// `BackedEnum` only on enums, `BackedEnum` only on backed ones.
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_interface_list(
    names: &[php_ast::owned::Name],
    owner: InterfaceListOwner,
    owner_fqcn: &str,
    db: &dyn MirDatabase,
    file: &Arc<str>,
    source: &str,
    source_map: &php_rs_parser::source_map::SourceMap,
    issues: &mut Vec<mir_issues::Issue>,
) {
    let (word, implicit): (&str, &[&str]) = match owner {
        InterfaceListOwner::Class => ("Class", &[]),
        InterfaceListOwner::Interface => ("Interface", &[]),
        InterfaceListOwner::Enum { backed: false } => ("Enum", &["UnitEnum"]),
        InterfaceListOwner::Enum { backed: true } => ("Enum", &["UnitEnum", "BackedEnum"]),
    };
    let resolved: Vec<String> = names
        .iter()
        .map(|name| crate::ast_ext::resolve_ast_name(name, db, file.as_ref()))
        .collect();
    let canonical = |fqcn: &str| -> String {
        crate::db::find_class_like(db, crate::db::Fqcn::from_str(db, fqcn))
            .map_or_else(|| fqcn.to_string(), |c| c.fqcn().to_string())
    };
    let mut report = |name: &php_ast::owned::Name, message: String, code: &str| {
        push_name_compile_error(name, message, code, file, source, source_map, issues);
    };
    // PHP stops at the first of these errors.
    for (i, iface) in resolved.iter().enumerate() {
        if let Some(target) = crate::db::find_class_like(db, crate::db::Fqcn::from_str(db, iface))
            .filter(|c| !c.is_interface())
        {
            report(
                &names[i],
                format!(
                    "{owner_fqcn} cannot implement {} - it is not an interface",
                    target.fqcn()
                ),
                "implements-non-interface",
            );
            return;
        }
        let repeated = resolved[..i].iter().any(|r| r.eq_ignore_ascii_case(iface))
            || implicit.iter().any(|r| r.eq_ignore_ascii_case(iface));
        if repeated {
            report(
                &names[i],
                format!(
                    "{word} {owner_fqcn} cannot implement previously implemented interface {}",
                    canonical(iface)
                ),
                "duplicate-interface",
            );
            return;
        }
    }
    for (i, iface) in resolved.iter().enumerate() {
        match owner {
            InterfaceListOwner::Class => {
                let enum_iface = if iface.eq_ignore_ascii_case("UnitEnum")
                    || iface.eq_ignore_ascii_case("BackedEnum")
                {
                    canonical(iface)
                } else if crate::db::extends_or_implements(db, iface, "UnitEnum") {
                    "UnitEnum".to_string()
                } else {
                    continue;
                };
                report(
                    &names[i],
                    format!("Non-enum class {owner_fqcn} cannot implement interface {enum_iface}"),
                    "enum-interface-on-class",
                );
                return;
            }
            InterfaceListOwner::Enum { backed: false } => {
                if crate::db::extends_or_implements(db, iface, "BackedEnum") {
                    report(
                        &names[i],
                        format!(
                            "Non-backed enum {owner_fqcn} cannot implement interface BackedEnum"
                        ),
                        "backed-enum-interface-on-pure-enum",
                    );
                    return;
                }
            }
            _ => return,
        }
    }
}

/// `class C extends X` where `X` is an enum or a trait (an interface is `UndefinedClass`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_extends_class_like_kind(
    parent: &php_ast::owned::Name,
    child_fqcn: &str,
    db: &dyn MirDatabase,
    file: &Arc<str>,
    source: &str,
    source_map: &php_rs_parser::source_map::SourceMap,
    issues: &mut Vec<mir_issues::Issue>,
) {
    let resolved = crate::ast_ext::resolve_ast_name(parent, db, file.as_ref());
    let Some(parent_like) =
        crate::db::find_class_like(db, crate::db::Fqcn::from_str(db, &resolved))
    else {
        return;
    };
    let (kind, code) = if parent_like.is_enum() {
        ("enum", "extends-enum")
    } else if parent_like.is_trait() {
        ("trait", "extends-trait")
    } else {
        return;
    };
    push_name_compile_error(
        parent,
        format!(
            "Class {child_fqcn} cannot extend {kind} {}",
            parent_like.fqcn()
        ),
        code,
        file,
        source,
        source_map,
        issues,
    );
}

/// PHP's compile-time checks on `use T { ... }` adaptations, across all of a class-like's
/// trait uses: each named trait exists, is a trait and is used; a precedence names a method
/// of its trait and does not exclude that trait; an unqualified alias is not ambiguous.
pub(crate) fn check_trait_adaptations<'u>(
    trait_uses: impl IntoIterator<Item = &'u php_ast::owned::TraitUseDecl>,
    owner_fqcn: &str,
    db: &dyn MirDatabase,
    file: &Arc<str>,
    source: &str,
    source_map: &php_rs_parser::source_map::SourceMap,
    issues: &mut Vec<mir_issues::Issue>,
) {
    use php_ast::owned::TraitAdaptationKind;
    let uses: Vec<_> = trait_uses.into_iter().collect();
    if uses.iter().all(|tu| tu.adaptations.is_empty()) {
        return;
    }
    let used: Vec<String> = uses
        .iter()
        .flat_map(|tu| tu.traits.iter())
        .map(|name| crate::ast_ext::resolve_ast_name(name, db, file.as_ref()))
        .collect();
    let has_method = |trait_fqcn: &str, method_lower: &str| {
        let here = crate::db::Fqcn::from_str(db, trait_fqcn);
        crate::db::class_ancestors_by_fqcn(db, here)
            .iter()
            .any(|t| {
                crate::db::find_class_like(db, crate::db::Fqcn::from_str(db, t.as_ref()))
                    .is_some_and(|c| c.own_methods().contains_key(method_lower))
            })
    };
    // The trait's canonical name, or the first error PHP gives for naming it here.
    let check_trait = |name: &php_ast::owned::Name| -> Result<String, mir_issues::IssueKind> {
        let resolved = crate::ast_ext::resolve_ast_name(name, db, file.as_ref());
        let Some(class_like) =
            crate::db::find_class_like(db, crate::db::Fqcn::from_str(db, &resolved))
        else {
            return Err(mir_issues::IssueKind::UndefinedTrait { name: resolved });
        };
        let canonical = class_like.fqcn().to_string();
        if !class_like.is_trait() {
            return Err(mir_issues::IssueKind::CompileError {
                message: format!(
                    "Class {canonical} is not a trait, Only traits may be used in 'as' and 'insteadof' statements"
                ),
                code: "adaptation-non-trait".to_string(),
            });
        }
        if !used.iter().any(|u| u.eq_ignore_ascii_case(&canonical)) {
            return Err(mir_issues::IssueKind::CompileError {
                message: format!("Required Trait {canonical} wasn't added to {owner_fqcn}"),
                code: "trait-not-used".to_string(),
            });
        }
        Ok(canonical)
    };
    let mut push = |span: php_ast::Span, kind: mir_issues::IssueKind| {
        let (line, col_start) = offset_to_line_col(source, span.start, source_map);
        let (line_end, col_end) = offset_to_line_col(source, span.end, source_map);
        issues.push(
            mir_issues::Issue::new(
                kind,
                mir_issues::Location {
                    file: file.clone(),
                    line,
                    line_end,
                    col_start,
                    col_end: clamp_col_end(line, line_end, col_start, col_end),
                },
            )
            .with_snippet(crate::parser::span_text(source, span).unwrap_or_default()),
        );
    };
    let compile_error = |message: String, code: &str| mir_issues::IssueKind::CompileError {
        message,
        code: code.to_string(),
    };
    for adaptation in uses.iter().flat_map(|tu| tu.adaptations.iter()) {
        match &adaptation.kind {
            TraitAdaptationKind::Precedence {
                trait_name,
                method,
                insteadof,
            } => {
                let winner = match check_trait(trait_name) {
                    Ok(winner) => winner,
                    Err(kind) => {
                        push(trait_name.span, kind);
                        continue;
                    }
                };
                let method_name = crate::parser::name_to_string_owned(method);
                let method_lower = crate::util::php_ident_lowercase(&method_name);
                if !has_method(&winner, &method_lower) {
                    push(
                        adaptation.span,
                        compile_error(
                            format!(
                                "A precedence rule was defined for {winner}::{method_name} but this method does not exist"
                            ),
                            "undefined-precedence-method",
                        ),
                    );
                    continue;
                }
                for excluded in insteadof.iter() {
                    match check_trait(excluded) {
                        Err(kind) => push(excluded.span, kind),
                        Ok(loser) if loser.eq_ignore_ascii_case(&winner) => push(
                            excluded.span,
                            compile_error(
                                format!(
                                    "Inconsistent insteadof definition. The method {method_name} is to be used from {winner}, but {winner} is also on the exclude list"
                                ),
                                "inconsistent-insteadof",
                            ),
                        ),
                        Ok(_) => continue,
                    }
                    break;
                }
            }
            TraitAdaptationKind::Alias {
                trait_name: Some(trait_name),
                ..
            } => {
                if let Err(kind) = check_trait(trait_name) {
                    push(trait_name.span, kind);
                }
            }
            TraitAdaptationKind::Alias {
                trait_name: None,
                method,
                ..
            } => {
                let method_name = crate::parser::name_to_string_owned(method);
                let method_lower = crate::util::php_ident_lowercase(&method_name);
                let mut providers = used.iter().filter_map(|u| {
                    let class_like =
                        crate::db::find_class_like(db, crate::db::Fqcn::from_str(db, u))?;
                    (class_like.is_trait() && has_method(u, &method_lower))
                        .then(|| class_like.fqcn().to_string())
                });
                if let (Some(first), Some(second)) = (providers.next(), providers.next()) {
                    push(
                        adaptation.span,
                        compile_error(
                            format!(
                                "An alias was defined for method {method_name}(), which exists in both {first} and {second}. Use {first}::{method_name} or {second}::{method_name} to resolve the ambiguity"
                            ),
                            "ambiguous-trait-alias",
                        ),
                    );
                }
            }
            _ => {}
        }
    }
}

fn push_name_compile_error(
    name: &php_ast::owned::Name,
    message: String,
    code: &str,
    file: &Arc<str>,
    source: &str,
    source_map: &php_rs_parser::source_map::SourceMap,
    issues: &mut Vec<mir_issues::Issue>,
) {
    let (line, col_start) = offset_to_line_col(source, name.span.start, source_map);
    let (line_end, col_end) = offset_to_line_col(source, name.span.end, source_map);
    issues.push(
        mir_issues::Issue::new(
            mir_issues::IssueKind::CompileError {
                message,
                code: code.to_string(),
            },
            mir_issues::Location {
                file: file.clone(),
                line,
                line_end,
                col_start,
                col_end: clamp_col_end(line, line_end, col_start, col_end),
            },
        )
        .with_snippet(crate::parser::span_text(source, name.span).unwrap_or_default()),
    );
}

pub(crate) fn is_pseudo_type(name: &str) -> bool {
    crate::util::is_native_type_name(name)
}

/// The class part of a docblock `Enum::Case` reference; other names unchanged.
pub(crate) fn docblock_class_part(name: &str) -> &str {
    name.split_once("::").map_or(name, |(class, _)| class)
}

/// Wide docblock gate: `is_pseudo_type` extended with the parser's full
/// keyword table (`interface-string`, `int-mask`, `class-string-map`, …).
/// Docblock keywords that survive parsing as a `TNamedObject` (backslash-
/// qualified spellings, raw `@throws` strings) must not reach `class_exists`.
/// Code-side checks (native type hints) keep `is_pseudo_type`: `Integer`,
/// `List`, … are legal class names in code, so the narrow gate stays there.
pub(crate) fn is_docblock_keyword(name: &str) -> bool {
    is_pseudo_type(name) || crate::parser::docblock::is_docblock_type_keyword(name)
}

// ---------------------------------------------------------------------------
// Expression class checking
// ---------------------------------------------------------------------------

pub(crate) fn check_expr_for_undefined_classes(
    expr: &php_ast::owned::Expr,
    db: &dyn MirDatabase,
    file: &Arc<str>,
    source: &str,
    source_map: &php_rs_parser::source_map::SourceMap,
    issues: &mut Vec<mir_issues::Issue>,
    _php_version: PhpVersion,
) {
    use php_ast::owned::ExprKind;
    if let ExprKind::ClassConstAccess(cca) = &expr.kind {
        // Check for undefined class in ::CONSTANT or ::class
        if let Some(resolved) = cca.class.kind.resolve_name_ref(db, file.as_ref()) {
            if !class_exists(db, &resolved) {
                let (line, col_start) =
                    offset_to_line_col(source, cca.class.span.start, source_map);
                let (line_end, col_end) =
                    offset_to_line_col(source, cca.class.span.end, source_map);
                issues.push(
                    mir_issues::Issue::new(
                        mir_issues::IssueKind::UndefinedClass { name: resolved },
                        mir_issues::Location {
                            file: file.clone(),
                            line,
                            line_end,
                            col_start,
                            col_end: clamp_col_end(line, line_end, col_start, col_end),
                        },
                    )
                    .with_snippet(
                        crate::parser::span_text(source, cca.class.span).unwrap_or_default(),
                    ),
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Unused param / variable emission
// ---------------------------------------------------------------------------

const MAGIC_METHODS_WITH_RUNTIME_PARAMS: &[&str] = &[
    "__get",
    "__set",
    "__call",
    "__callStatic",
    "__isset",
    "__unset",
    "__unserialize",
];

/// `contract_param_count` is the highest declared param count among any
/// parent class, interface, or trait method of this same name — an override
/// can never drop below that many params (`check_overrides`'s own "child has
/// fewer params than parent" rule), so a param at one of those positions
/// can't be removed and isn't worth flagging even if this override's body
/// doesn't read it (e.g. a no-op `NullLogger::log()` implementing
/// `LoggerInterface::log()`). Params beyond that count were added by this
/// override itself and are checked normally.
pub(crate) fn emit_unused_params(
    params: &[mir_codebase::DeclaredParam],
    ctx: &crate::flow_state::FlowState,
    method_name: &str,
    file: &Arc<str>,
    issues: &mut Vec<mir_issues::Issue>,
    contract_param_count: usize,
) {
    if MAGIC_METHODS_WITH_RUNTIME_PARAMS.contains(&method_name) {
        return;
    }
    let mut real_index = 0usize;
    for p in params {
        let name = p.name.as_ref().trim_start_matches('$');
        // Skip the synthetic variadic param injected by func_get_args() detection —
        // its name "..." is not a valid PHP identifier and never appears in source.
        if name == "..." {
            continue;
        }
        let index = real_index;
        real_index += 1;
        if index < contract_param_count {
            continue;
        }
        let name_sym = mir_types::Name::from(name);
        if !ctx.read_vars.contains(&name_sym) {
            let (line, col_start, line_end, col_end) = ctx
                .var_locations
                .get(&name_sym)
                .copied()
                .unwrap_or((1, 0, 1, 0));
            issues.push(
                mir_issues::Issue::new(
                    mir_issues::IssueKind::UnusedParam {
                        name: name.to_string(),
                    },
                    mir_issues::Location {
                        file: file.clone(),
                        line,
                        line_end,
                        col_start,
                        col_end: clamp_col_end(line, line_end, col_start, col_end),
                    },
                )
                .with_snippet(format!("${name}")),
            );
        }
    }
}

/// A `__toString` method must return a `string`. Emits `InvalidToString` when
/// the effective return type (declared if present, else inferred from the body)
/// is definitely not a string. Conservative: `mixed`/empty types are skipped so
/// incomplete inference never produces a false positive.
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_to_string_return(
    fqcn: &str,
    declared_return: Option<&mir_types::Type>,
    inferred: &mir_types::Type,
    body_span: &php_ast::Span,
    file: &Arc<str>,
    source: &str,
    source_map: &php_rs_parser::source_map::SourceMap,
    issues: &mut Vec<mir_issues::Issue>,
) {
    let effective = declared_return.unwrap_or(inferred);
    if effective.is_mixed() || effective.is_empty() {
        return;
    }
    if effective.types.iter().all(|a| a.is_string()) {
        return;
    }
    let (line, col_start) = offset_to_line_col(source, body_span.start, source_map);
    let (line_end, col_end) = offset_to_line_col(source, body_span.end, source_map);
    issues.push(mir_issues::Issue::new(
        mir_issues::IssueKind::InvalidToString {
            class: fqcn.to_string(),
        },
        mir_issues::Location {
            file: file.clone(),
            line,
            line_end,
            col_start,
            col_end: clamp_col_end(line, line_end, col_start, col_end),
        },
    ));
}

/// True when a declared return type obliges every code path to `return` a
/// value, so falling off the end of the body is an error. Conservative:
/// `void`/`mixed`/nullable returns are exempt (falling off yields `null`,
/// which those accept or which is moot). `never` is NOT exempt: a `: never`
/// body that falls off the end is a bug — it must always throw/exit/diverge.
/// Iterable/generator-like returns are exempt because a generator body
/// legitimately never returns.
fn return_requires_value(t: &mir_types::Type) -> bool {
    use mir_types::Atomic;
    if t.is_empty() || t.is_void() || t.is_mixed() || t.is_nullable() {
        return false;
    }
    // `static|void`, `T|void` — void in a union means implicit return is valid.
    if t.contains(|a| matches!(a, Atomic::TVoid)) {
        return false;
    }
    // Conditional and template return types are resolved per-call/contextually;
    // an empty-bodied stub with such a return must not be flagged (mirrors the
    // exemption in `analyze_return_stmt`).
    if t.types.iter().any(|a| {
        matches!(
            a,
            Atomic::TConditional { .. } | Atomic::TTemplateParam { .. }
        )
    }) {
        return false;
    }
    !t.types.iter().any(|a| match a {
        Atomic::TNamedObject { fqcn, .. } => {
            let n = fqcn.trim_start_matches('\\');
            n.eq_ignore_ascii_case("Generator")
                || n.eq_ignore_ascii_case("Iterator")
                || n.eq_ignore_ascii_case("IteratorAggregate")
                || n.eq_ignore_ascii_case("Traversable")
                || n.eq_ignore_ascii_case("iterable")
        }
        // `iterable` and array returns also cover generator bodies.
        Atomic::TArray { .. }
        | Atomic::TList { .. }
        | Atomic::TNonEmptyArray { .. }
        | Atomic::TNonEmptyList { .. }
        | Atomic::TKeyedArray { .. } => true,
        _ => false,
    })
}

/// Emit `InvalidReturnType` when a value-returning function/method can reach the
/// end of its body without returning. `diverges` is the flow flag after body
/// analysis: `true` means every path already returned/threw/exited. `span` is
/// the native return type hint, or the body when only a docblock declares it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_missing_return(
    declared_return: Option<&mir_types::Type>,
    diverges: bool,
    span: &php_ast::Span,
    file: &Arc<str>,
    source: &str,
    source_map: &php_rs_parser::source_map::SourceMap,
    issues: &mut Vec<mir_issues::Issue>,
) {
    if diverges {
        return;
    }
    let Some(declared) = declared_return else {
        return;
    };
    if !return_requires_value(declared) {
        return;
    }
    let (line, col_start) = offset_to_line_col(source, span.start, source_map);
    let (line_end, col_end) = offset_to_line_col(source, span.end, source_map);
    issues.push(mir_issues::Issue::new(
        mir_issues::IssueKind::InvalidReturnType {
            expected: format!("{declared}"),
            actual: "void".to_string(),
        },
        mir_issues::Location {
            file: file.clone(),
            line,
            line_end,
            col_start,
            col_end: clamp_col_end(line, line_end, col_start, col_end),
        },
    ));
}

/// Returns true for Blade templates and files under `resources/views/`.
/// Splits into path components on either separator instead of matching a
/// substring, since a path can mix `/` and `\` (e.g. `PathBuf::join` doesn't
/// normalize separators already present in the joined-in string, so a Windows
/// temp-dir path plus a `resources/views/x.php` fixture name yields
/// `...\resources/views/x.php`). This runs on every variable read, so it
/// avoids allocating a normalized copy.
pub(crate) fn is_view_template_path(file: &str) -> bool {
    if file.ends_with(".blade.php") {
        return true;
    }
    let mut components = file.split(['/', '\\']);
    let Some(mut prev) = components.next() else {
        return false;
    };
    for comp in components {
        if prev == "resources" && comp == "views" {
            return true;
        }
        prev = comp;
    }
    false
}

pub(crate) fn emit_unused_variables(
    ctx: &crate::flow_state::FlowState,
    file: &Arc<str>,
    issues: &mut Vec<mir_issues::Issue>,
) {
    // View template files have variables injected from the calling scope; unused-variable
    // diagnostics are false positives there.
    if is_view_template_path(file) {
        return;
    }

    const SUPERGLOBALS: &[&str] = &[
        "_SERVER", "_GET", "_POST", "_REQUEST", "_SESSION", "_COOKIE", "_FILES", "_ENV", "GLOBALS",
        "argv", "argc",
    ];

    // Helper: should we skip this variable name?
    let skip = |name: &mir_types::Name| -> bool {
        ctx.param_names.contains(name)
            || SUPERGLOBALS.contains(&name.as_str())
            || name == "this"
            || name.starts_with('_')
            // Synthetic narrowing key for a property chain (`this->dto`), not a PHP variable.
            || name.contains("->")
            || ctx.foreach_byref_var_names.contains(name)
            || ctx.catch_var_names.contains(name)
            // A dynamic-name compact() call in this scope reads an unknowable set
            // of variable names — any write in scope could be consumed by it.
            || ctx.has_dynamic_var_read
    };

    // Emit at most one UnusedVariable/UnusedForeachValue per variable name to avoid
    // noise from multiple dead-write occurrences in complex control flow.
    let mut emitted_names: rustc_hash::FxHashSet<mir_types::Name> =
        rustc_hash::FxHashSet::default();

    let mut push = |name: mir_types::Name, // Name is Copy
                    line: u32,
                    col_start: u16,
                    line_end: u32,
                    col_end: u16,
                    issues: &mut Vec<mir_issues::Issue>| {
        if emitted_names.insert(name) {
            let kind = if ctx.foreach_value_var_names.contains(&name) {
                mir_issues::IssueKind::UnusedForeachValue {
                    name: name.to_string(),
                }
            } else {
                mir_issues::IssueKind::UnusedVariable {
                    name: name.to_string(),
                }
            };
            issues.push(mir_issues::Issue::new(
                kind,
                mir_issues::Location {
                    file: file.clone(),
                    line,
                    line_end,
                    col_start,
                    col_end: clamp_col_end(line, line_end, col_start, col_end),
                },
            ));
        }
    };

    // Dead writes: values overwritten without being read (detected at overwrite time).
    // These are emitted at the location of the overwritten (dead) write.
    // A write consumed by a read on ANY path (e.g. the loop-never-ran path
    // after `foreach { $x = ...; }`) is not dead.
    for (name, line, col_start, line_end, col_end) in ctx.dead_writes.iter() {
        if skip(name)
            || ctx
                .consumed_write_locs
                .contains(&(*name, (*line, *col_start, *line_end, *col_end)))
        {
            continue;
        }
        push(*name, *line, *col_start, *line_end, *col_end, issues);
    }

    // Remaining pending writes: variables with a write that was never consumed.
    // This covers both "variable never read at all" and compound-op results not read.
    for (name, locs) in ctx.last_write_locs.iter() {
        if skip(name) {
            continue;
        }
        for (line, col_start, line_end, col_end) in locs {
            if ctx
                .consumed_write_locs
                .contains(&(*name, (*line, *col_start, *line_end, *col_end)))
            {
                continue;
            }
            push(*name, *line, *col_start, *line_end, *col_end, issues);
        }
    }

    // Fallback for variables in assigned_vars that lack last_write_locs entries
    // (e.g. created via set_var without record_var_location in older code paths).
    for name in ctx.assigned_vars.iter() {
        if skip(name) {
            continue;
        }
        if !ctx.read_vars.contains(name) && !ctx.last_write_locs.contains_key(name) {
            let (line, col_start, line_end, col_end) =
                ctx.var_locations.get(name).copied().unwrap_or((1, 0, 1, 0));
            push(*name, line, col_start, line_end, col_end, issues);
        }
    }
}

/// Turns a panic in one file's analysis into an issue on that file. Salsa
/// cancellation still unwinds; a panic propagated from another thread's query
/// is reported here too, since this file's result depends on it.
pub(crate) fn analyzer_error(
    file: std::sync::Arc<str>,
    payload: Box<dyn std::any::Any + Send>,
) -> mir_issues::Issue {
    if let Some(cancelled) = payload.downcast_ref::<salsa::Cancelled>() {
        if !matches!(cancelled, salsa::Cancelled::PropagatedPanic) {
            std::panic::resume_unwind(payload);
        }
    }
    let message = payload
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .or_else(|| {
            payload
                .downcast_ref::<salsa::Cancelled>()
                .map(|c| c.to_string())
        })
        .unwrap_or_else(|| "panic".to_string());
    mir_issues::Issue::new(
        mir_issues::IssueKind::AnalyzerError { message },
        mir_types::Location::new(file, 1, 1, 0, 0),
    )
}

/// Runs `f` for `file`, turning a panic into an [`analyzer_error`] issue.
pub(crate) fn catch_file_panic<T>(
    file: &std::sync::Arc<str>,
    f: impl FnOnce() -> T,
) -> Result<T, Box<mir_issues::Issue>> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .map_err(|payload| Box::new(analyzer_error(file.clone(), payload)))
}

#[cfg(test)]
mod tests {
    use super::is_view_template_path;

    #[test]
    fn offset_to_line_col_counts_chars_from_the_line_start() {
        let source = "<?php\r\n$a = 'é';\n\n  $b = 1;\n";
        let map = php_rs_parser::source_map::SourceMap::new(source);
        let at = |needle: &str| {
            let offset = source.find(needle).unwrap() as u32;
            super::offset_to_line_col(source, offset, &map)
        };
        assert_eq!(super::offset_to_line_col(source, 0, &map), (1, 0));
        assert_eq!(at("\r"), (1, 5));
        assert_eq!(at("$a"), (2, 0));
        // `é` is two bytes but one column.
        assert_eq!(at("';"), (2, 7));
        assert_eq!(at("\n\n"), (2, 9));
        assert_eq!(at("$b"), (4, 2));
        let end = source.len() as u32;
        assert_eq!(super::offset_to_line_col(source, end, &map), (5, 0));
    }

    #[test]
    fn blade_file_is_view_template() {
        assert!(is_view_template_path("dashboard.blade.php"));
    }

    #[test]
    fn unix_style_path_is_view_template() {
        assert!(is_view_template_path("/app/resources/views/dashboard.php"));
    }

    #[test]
    fn windows_style_path_is_view_template() {
        assert!(is_view_template_path(
            r"C:\app\resources\views\dashboard.php"
        ));
    }

    #[test]
    fn mixed_separator_path_is_view_template() {
        // PathBuf::join doesn't normalize separators already present in the
        // joined-in string, so a Windows temp dir plus a fixture name written
        // with forward slashes yields a path mixing both separators.
        assert!(is_view_template_path(
            r"C:\Users\runner\Temp\mir_fixture_0\resources/views/dashboard.php"
        ));
    }

    #[test]
    fn non_view_path_is_not_view_template() {
        assert!(!is_view_template_path("/app/src/Controller.php"));
        assert!(!is_view_template_path(r"C:\app\src\Controller.php"));
    }
}
