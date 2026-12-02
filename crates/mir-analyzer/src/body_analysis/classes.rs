use super::*;

/// Recursively collects every `TNamedObject` FQCN in `ty`, including ones
/// nested inside its own type-argument list (e.g. `Box<Wrapper<Foo>>` yields
/// `Box`, `Wrapper`, and `Foo`), inside an array/list element or key type
/// (`Foo[]`, `array<int, Foo>`, `list<Foo>`), or inside an intersection
/// (`Foo&Bar`) — otherwise these common docblock shapes never get their
/// element/member class existence-checked or reference-recorded.
pub(super) fn collect_named_object_fqcns(ty: &mir_types::Type, out: &mut Vec<mir_types::Name>) {
    for atomic in &ty.types {
        match atomic {
            mir_types::Atomic::TNamedObject { fqcn, type_params } => {
                out.push(*fqcn);
                for tp in type_params.iter() {
                    collect_named_object_fqcns(tp, out);
                }
            }
            mir_types::Atomic::TArray { key, value } => {
                collect_named_object_fqcns(key, out);
                collect_named_object_fqcns(value, out);
            }
            mir_types::Atomic::TList { value } => {
                collect_named_object_fqcns(value, out);
            }
            mir_types::Atomic::TIntersection { parts } => {
                for part in parts.iter() {
                    collect_named_object_fqcns(part, out);
                }
            }
            _ => {}
        }
    }
}

/// Same recursive walk as [`collect_named_object_fqcns`], but also carries
/// each occurrence's supplied type-argument count — used to check a
/// generic class reference's arity (`TypedMap<string>` against a class
/// declaring 2 template params), which the bare-name list loses entirely.
pub(super) fn collect_named_object_fqcns_with_arity(
    ty: &mir_types::Type,
    out: &mut Vec<(mir_types::Name, usize)>,
) {
    for atomic in &ty.types {
        match atomic {
            mir_types::Atomic::TNamedObject { fqcn, type_params } => {
                // `template-type<Obj, Cls, 'T'>` is a utility type, not a class.
                if !crate::subtype::is_type_operator(fqcn) {
                    out.push((*fqcn, type_params.len()));
                } else if fqcn.as_str() != "template-type" {
                    // `new<T>` / `T[K]` arguments name templates and constants, not classes.
                    continue;
                }
                for tp in type_params.iter() {
                    collect_named_object_fqcns_with_arity(tp, out);
                }
            }
            mir_types::Atomic::TArray { key, value } => {
                collect_named_object_fqcns_with_arity(key, out);
                collect_named_object_fqcns_with_arity(value, out);
            }
            mir_types::Atomic::TList { value } => {
                collect_named_object_fqcns_with_arity(value, out);
            }
            mir_types::Atomic::TIntersection { parts } => {
                for part in parts.iter() {
                    collect_named_object_fqcns_with_arity(part, out);
                }
            }
            _ => {}
        }
    }
}

/// Shared arity check for a generic class reference found inside a
/// docblock type (`@var`/`@param`/`@return`): a supplied type-argument
/// count of 0 is the bare-generic-reference shorthand (deliberately not
/// flagged — mirrors the existing `@var` check in `stmt/mod.rs`); a
/// non-zero count that doesn't match the class's own declared template
/// arity is a real error.
pub(super) fn check_generic_arity(
    db: &dyn crate::db::MirDatabase,
    fqcn: &mir_types::Name,
    supplied_count: usize,
) -> Option<String> {
    if supplied_count == 0 {
        return None;
    }
    // `Generator`/`Iterator`/`IteratorAggregate`/`Traversable` all have an
    // established 1-or-2-arg shorthand (`Generator<TValue>`,
    // `Iterator<TKey, TValue>`, ...) distinct from their full declared
    // template arity — already recognized elsewhere by
    // `stmt::loops::resolve_iterator_item_types`/`generator_item_types`, not
    // a real arity error.
    let bare = fqcn.as_ref().trim_start_matches('\\');
    if matches!(
        bare.to_ascii_lowercase().as_str(),
        "generator" | "iterator" | "iteratoraggregate" | "traversable"
    ) {
        return None;
    }
    let declared_count = crate::db::class_template_params(db, fqcn.as_ref())
        .map(|tps| tps.len())
        .unwrap_or(0);
    if declared_count == supplied_count {
        return None;
    }
    Some(format!(
        "{fqcn} expects {declared_count} template argument(s), got {supplied_count}"
    ))
}

impl<'a> BodyAnalyzer<'a> {
    #[allow(clippy::too_many_arguments)]
    fn analyze_property_hooks(
        &self,
        hooks: &[php_ast::owned::PropertyHook],
        property_name: &str,
        property_ty: Option<mir_types::Type>,
        fqcn: &str,
        parent_fqcn: Option<Arc<str>>,
        file: &Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
        all_issues: &mut Vec<Issue>,
        mut all_symbols: Option<&mut Vec<ResolvedSymbol>>,
    ) {
        use crate::flow_state::FlowState;
        use crate::stmt::StatementsAnalyzer;
        for hook in hooks {
            for param in hook.params.iter() {
                if let Some(hint) = &param.type_hint {
                    self.check_and_record_type_hint_classes(
                        hint,
                        file,
                        source,
                        source_map,
                        all_issues,
                        self.collect_symbols
                            .then_some(all_symbols.as_deref_mut())
                            .flatten(),
                    );
                }
            }

            if hook.params.iter().any(|p| p.default.is_some()) {
                let mut buf = self.issue_buffer();
                let mut sa = StatementsAnalyzer::new(
                    self.db,
                    file.clone(),
                    source,
                    source_map,
                    &mut buf,
                    all_symbols.as_deref_mut(),
                    &self.navigation_facts,
                    &self.resolved_navigation_facts,
                    self.php_version,
                    self.mode,
                );
                sa.collect_symbols = self.collect_symbols;
                sa.capture_symbol_types = self.capture_symbol_types;
                sa.codebase_symbols_only = self.codebase_symbols_only;
                sa.collect_navigation_facts = self.collect_navigation_facts;
                sa.collect_resolved_navigation_facts = self.collect_resolved_navigation_facts;
                let mut default_ctx = FlowState::new();
                default_ctx.self_fqcn = Some(Arc::from(fqcn));
                default_ctx.parent_fqcn = parent_fqcn.clone();
                default_ctx.static_fqcn = Some(Arc::from(fqcn));
                for p in hook.params.iter() {
                    if let Some(default) = &p.default {
                        let mut ea = sa.expr_analyzer(&default_ctx);
                        let _ = ea.analyze(default, &mut default_ctx);
                    }
                }
                drop(sa);
                if self.mode == AnalysisMode::Full {
                    all_issues.extend(buf.into_all_issues());
                }
            }

            let params: Vec<mir_codebase::DeclaredParam> = if hook.params.is_empty()
                && matches!(hook.kind, php_ast::ast::PropertyHookKind::Set)
            {
                vec![mir_codebase::DeclaredParam {
                    closure_this: None,
                    name: mir_types::Name::new("value"),
                    ty: mir_codebase::wrap_param_type(property_ty.clone()),
                    out_ty: None,
                    doc_type_raw: None,
                    doc_type_file: None,
                    has_default: false,
                    default_text: None,
                    is_variadic: false,
                    is_byref: hook.by_ref,
                    is_optional: false,
                }]
            } else {
                hook.params
                    .iter()
                    .enumerate()
                    .map(|(i, p)| {
                        let explicit_ty = p
                            .type_hint
                            .as_ref()
                            .map(|hint| crate::parser::type_from_hint_owned(hint, Some(fqcn)));
                        let ty = explicit_ty.or_else(|| {
                            if matches!(hook.kind, php_ast::ast::PropertyHookKind::Set) && i == 0 {
                                property_ty.clone()
                            } else {
                                None
                            }
                        });
                        mir_codebase::DeclaredParam {
                            closure_this: None,
                            name: mir_types::Name::new(
                                p.name.as_str().unwrap_or("").trim_start_matches('$'),
                            ),
                            ty: mir_codebase::wrap_param_type(ty),
                            out_ty: None,
                            doc_type_raw: None,
                            doc_type_file: None,
                            has_default: p.default.is_some(),
                            default_text: None,
                            is_variadic: p.variadic,
                            is_byref: p.by_ref,
                            is_optional: p.default.is_some() || p.variadic,
                        }
                    })
                    .collect()
            };

            let return_ty = match hook.kind {
                php_ast::ast::PropertyHookKind::Get => property_ty.clone(),
                php_ast::ast::PropertyHookKind::Set => Some(mir_types::Type::void()),
                _ => None,
            };

            let mut ctx = FlowState::for_method(
                &crate::subtype::canonical_params(self.db, &params),
                return_ty,
                Arc::from([]),
                Some(Arc::from(fqcn)),
                parent_fqcn.clone(),
                Some(Arc::from(fqcn)),
                crate::body_analysis::is_strict_types_file(source),
                false,
                false,
            );
            ctx.current_method_name = Some(Arc::from(match hook.kind {
                php_ast::ast::PropertyHookKind::Get => "__property_get",
                php_ast::ast::PropertyHookKind::Set => "__property_set",
                _ => "__property_hook",
            }));
            ctx.hooked_property = Some(Arc::from(property_name));

            seed_param_locations(&mut ctx, &hook.params, source, source_map);
            record_param_symbols(
                all_symbols.as_deref_mut(),
                file,
                &hook.params,
                &ctx,
                self.collect_symbols,
                self.capture_symbol_types,
                self.codebase_symbols_only,
            );

            let mut buf = self.issue_buffer();
            let mut sa = StatementsAnalyzer::new(
                self.db,
                file.clone(),
                source,
                source_map,
                &mut buf,
                all_symbols.as_deref_mut(),
                &self.navigation_facts,
                &self.resolved_navigation_facts,
                self.php_version,
                self.mode,
            );
            sa.collect_symbols = self.collect_symbols;
            sa.capture_symbol_types = self.capture_symbol_types;
            sa.codebase_symbols_only = self.codebase_symbols_only;
            sa.collect_navigation_facts = self.collect_navigation_facts;
            sa.collect_resolved_navigation_facts = self.collect_resolved_navigation_facts;

            match &hook.body {
                php_ast::owned::PropertyHookBody::Block(block) => {
                    ctx.is_generator = body_has_yield(&block.stmts);
                    sa.analyze_stmts(&block.stmts, &mut ctx);
                }
                php_ast::owned::PropertyHookBody::Expression(expr) => {
                    let mut ea = sa.expr_analyzer(&ctx);
                    let _ = ea.analyze(expr, &mut ctx);
                }
                php_ast::owned::PropertyHookBody::Abstract => {}
                _ => {}
            }

            drop(sa);
            if self.mode == AnalysisMode::Full {
                all_issues.extend(buf.into_all_issues());
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    /// Property-member checks shared by the class and trait paths: type-hint
    /// class resolution when a hint is present, `MissingPropertyType`
    /// otherwise (Full mode).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_property_member(
        &self,
        prop: &php_ast::owned::PropertyDecl,
        member_span: &php_ast::Span,
        fqcn: &str,
        file: &Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
        all_issues: &mut Vec<Issue>,
    ) {
        if self.collect_navigation_facts {
            if let Some(name) = prop.name.as_str().filter(|n| !n.is_empty()) {
                let span = prop.name.span;
                if span.end > span.start {
                    self.navigation_facts.borrow_mut().push(NavigationFact {
                        span,
                        expr_span: None,
                        name: crate::Name::property(fqcn, name),
                    });
                }
            }
        }

        // Record the declaration name under a name-only key so find-references
        // with an unresolvable receiver ($x->prop on an untyped $x) can still
        // surface matching declarations, mirroring `methdecl:` for methods.
        if self.mode == AnalysisMode::Full && self.record_reference_locations {
            if let Some(name) = prop.name.as_str() {
                if !name.is_empty() {
                    let span = prop.name.span;
                    if span.end > span.start {
                        let (line, col_start) =
                            crate::diagnostics::offset_to_line_col(source, span.start, source_map);
                        let (_, col_end) =
                            crate::diagnostics::offset_to_line_col(source, span.end, source_map);
                        // The span covers `$name`; narrow past the sigil so the
                        // posting's column range matches the bare name, same as
                        // the `propname:` fallback recorded elsewhere.
                        self.db.record_reference_location(crate::db::RefLoc {
                            // Property names are case-sensitive in PHP (unlike
                            // methods) — keyed as-declared, matching the
                            // `propname:` fallback's casing.
                            symbol_key: self.propdecl_ref_key(name),
                            file: file.clone(),
                            line,
                            col_start: col_start + 1,
                            col_end,
                        });
                    }
                }
            }
        }
        if let Some(hint) = &prop.type_hint {
            self.check_and_record_type_hint_classes(
                hint, file, source, source_map, all_issues, None,
            );
        } else {
            self.check_property_docblock_classes(
                prop,
                member_span,
                fqcn,
                file,
                source,
                source_map,
                all_issues,
            );
            // A valid `@var` docblock already gives this property an explicit
            // type even though there's no native `type_hint` —
            // `MissingPropertyType` should only fire when there's no USABLE
            // type annotation at all, not just no *native* one. A malformed
            // `@var` (already flagged separately as `InvalidDocblock`) doesn't
            // count as usable, so `MissingPropertyType` still fires for those.
            let has_docblock_type = prop.doc_comment.as_ref().is_some_and(|c| {
                let parsed = crate::parser::DocblockParser::parse(&c.text);
                parsed.var_type.is_some() && parsed.invalid_annotations.is_empty()
            });
            // An untyped readonly property is already the parser's `untyped-readonly-property`.
            let natively_readonly = || {
                prop.modifiers.is_readonly
                    || prop.name.as_str().is_some_and(|n| {
                        crate::db::find_property_in_class(
                            self.db,
                            crate::db::Fqcn::from_str(self.db, fqcn),
                            n,
                        )
                        .is_some_and(|def| def.has_native_readonly)
                    })
            };
            if self.mode == AnalysisMode::Full
                && !has_docblock_type
                && !natively_readonly()
                && !prop
                    .name
                    .as_str()
                    .is_some_and(|n| self.overrides_untyped_parent_property(fqcn, n))
            {
                let prop_name = prop.name.as_str().unwrap_or("").to_string();
                let start = crate::parser::skip_leading_attributes(source, member_span.start);
                let (line, col_start) =
                    crate::diagnostics::offset_to_line_col(source, start, source_map);
                let (line_end, col_end) =
                    crate::diagnostics::offset_to_line_col(source, member_span.end, source_map);
                all_issues.push(mir_issues::Issue::new(
                    mir_issues::IssueKind::MissingPropertyType {
                        class: fqcn.to_string(),
                        property: prop_name,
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
            }
        }
    }

    /// Analyzes a class constant's value when it refers to other constants or
    /// classes, recording those references and reporting a typed constant
    /// whose value its type rejects.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn analyze_class_const_value(
        &self,
        constant: &php_ast::owned::ClassConstDecl,
        members: Option<&[php_ast::owned::ClassMember]>,
        scope_cx: &MethodScopeCx,
        file: &Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
        all_issues: &mut Vec<Issue>,
    ) {
        if self.mode != AnalysisMode::Full || !crate::stmt::refers_to_constant(&constant.value) {
            return;
        }
        let mut ctx = crate::flow_state::FlowState::new();
        ctx.self_fqcn = Some(scope_cx.fqcn.clone());
        ctx.parent_fqcn = scope_cx.parent_fqcn.clone();
        ctx.static_fqcn = Some(scope_cx.fqcn.clone());
        ctx.strict_types = scope_cx.strict_types;
        // The value's own issues come from the class constant checks; only its type is needed.
        let mut buf = mir_issues::IssueBuffer::new().discarding();
        let mut sa = crate::stmt::StatementsAnalyzer::new(
            self.db,
            file.clone(),
            source,
            source_map,
            &mut buf,
            None,
            &self.navigation_facts,
            &self.resolved_navigation_facts,
            self.php_version,
            self.mode,
        );
        let value_ty = sa.expr_analyzer(&ctx).analyze(&constant.value, &mut ctx);
        let Some(members) = members else {
            return;
        };
        if self.php_version < crate::PhpVersion::new(8, 3) || constant.type_hint.is_none() {
            return;
        }
        let Some(kind) =
            sa.class_const_value_type_issue(&scope_cx.fqcn, constant, members, &value_ty)
        else {
            return;
        };
        let span = constant.value.span;
        let (line, col_start) =
            crate::diagnostics::offset_to_line_col(source, span.start, source_map);
        let (line_end, col_end) =
            crate::diagnostics::offset_to_line_col(source, span.end, source_map);
        all_issues.push(Issue::new(
            kind,
            mir_issues::Location {
                file: file.clone(),
                line,
                line_end,
                col_start,
                col_end: crate::diagnostics::clamp_col_end(line, line_end, col_start, col_end),
            },
        ));
    }

    /// Record a class constant's declaration under a name-only `cnstdecl:`
    /// key, mirroring `methdecl:`/`propdecl:` — so find-references with an
    /// unknown owner (`Foo::BAR` on an unresolvable `Foo`) can still surface
    /// the declaration. Shared by class/trait/interface/enum member loops.
    pub(super) fn record_class_const_decl(
        &self,
        constant: &php_ast::owned::ClassConstDecl,
        fqcn: &str,
        file: &Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
    ) {
        let Some(name) = constant.name.as_str() else {
            return;
        };
        if name.is_empty() {
            return;
        }
        let span = constant.name.span;
        if span.end <= span.start {
            return;
        }
        if self.collect_navigation_facts {
            self.navigation_facts.borrow_mut().push(NavigationFact {
                span,
                expr_span: None,
                name: crate::Name::class_constant(fqcn, name),
            });
        }
        if self.mode != AnalysisMode::Full {
            return;
        }
        let (line, col_start) =
            crate::diagnostics::offset_to_line_col(source, span.start, source_map);
        let (_, col_end) = crate::diagnostics::offset_to_line_col(source, span.end, source_map);
        // Constant names are case-sensitive in PHP, same as properties.
        if !self.record_reference_locations {
            return;
        }
        self.db.record_reference_location(crate::db::RefLoc {
            symbol_key: self.constdecl_ref_key(name),
            file: file.clone(),
            line,
            col_start,
            col_end,
        });
    }

    /// PHP forbids adding a type to an inherited untyped property, so a redeclaration can't have one.
    fn overrides_untyped_parent_property(&self, fqcn: &str, name: &str) -> bool {
        let db = self.db;
        crate::db::find_class_like(db, crate::db::Fqcn::from_str(db, fqcn))
            .and_then(|class| class.parent().cloned())
            .and_then(|parent| {
                crate::db::find_property_in_chain(db, crate::db::Fqcn::from_str(db, &parent), name)
            })
            .is_some_and(|(_, def)| {
                !def.from_docblock
                    && !def.has_native_type
                    && def.visibility != mir_codebase::definitions::Visibility::Private
            })
    }

    /// `UndefinedDocblockClass`/`cls:` usage for a property's `@var` docblock
    /// type when it has no native type hint (the native-hint path is checked
    /// via `check_and_record_type_hint_classes` instead). Reuses the
    /// collector-resolved `PropertyDef.ty`, which already has `@var` applied.
    #[allow(clippy::too_many_arguments)]
    fn check_property_docblock_classes(
        &self,
        prop: &php_ast::owned::PropertyDecl,
        member_span: &php_ast::Span,
        fqcn: &str,
        file: &Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
        all_issues: &mut Vec<Issue>,
    ) {
        if self.mode != AnalysisMode::Full {
            return;
        }
        let prop_name = prop.name.as_str().unwrap_or("");
        if prop_name.is_empty() {
            return;
        }
        let key = crate::db::Fqcn::from_str(self.db, fqcn);
        let Some(def) = crate::db::find_property_in_class(self.db, key, prop_name) else {
            return;
        };
        let Some(ty) = def.ty.as_deref() else {
            return;
        };
        let start = crate::parser::skip_leading_attributes(source, member_span.start);
        let (line, col_start) = crate::diagnostics::offset_to_line_col(source, start, source_map);
        let (line_end, col_end) =
            crate::diagnostics::offset_to_line_col(source, member_span.end, source_map);
        for atomic in &ty.types {
            if let mir_types::Atomic::TNamedObject { fqcn: cls_fqcn, .. } = atomic {
                if crate::diagnostics::is_docblock_keyword(cls_fqcn.as_ref()) {
                    continue;
                }
                if !crate::db::class_exists(
                    self.db,
                    crate::diagnostics::docblock_class_part(cls_fqcn.as_ref()),
                ) {
                    all_issues.push(mir_issues::Issue::new(
                        mir_issues::IssueKind::UndefinedDocblockClass {
                            name: cls_fqcn.to_string(),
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
                } else if self.mode == AnalysisMode::Full && self.record_reference_locations {
                    self.db.record_reference_location(crate::db::RefLoc {
                        symbol_key: self.class_ref_key(cls_fqcn.as_ref()),
                        file: file.clone(),
                        line,
                        col_start,
                        col_end: crate::diagnostics::clamp_col_end(
                            line, line_end, col_start, col_end,
                        ),
                    });
                }
            }
        }
    }

    /// `UndefinedDocblockClass` for a method's own `@return` docblock type.
    /// Free functions already get this check (`analyze_fn_decl`) against
    /// their collector-resolved signature; methods never did, so
    /// `/** @return UndefinedClass */` on a method silently passed even
    /// though the identical tag on a free function is flagged.
    ///
    /// Deliberately reuses `method_chain_signature`'s already-resolved
    /// return type (the same value `FlowState` is built from) rather than
    /// re-parsing the raw docblock: that value has already had `@template`
    /// references substituted to `TTemplateParam` and `@psalm-type`/
    /// `@phpstan-type` aliases expanded by the collector, so any
    /// `TNamedObject` still present genuinely names a class — no need to
    /// re-derive template/alias awareness here.
    fn check_method_docblock_classes(
        &self,
        method: &php_ast::owned::MethodDecl,
        fqcn: &str,
        file: &Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
        all_issues: &mut Vec<Issue>,
    ) {
        if self.mode != AnalysisMode::Full {
            return;
        }
        let method_name = method.name.as_str().unwrap_or("");
        if method_name.is_empty() {
            return;
        }
        let (params, return_ty, _, _) =
            method_chain_signature(self.db, file.as_ref(), fqcn, method_name);
        if let Some(doc_ty) = return_ty.filter(|t| t.from_docblock) {
            if doc_ty
                .types
                .iter()
                .any(|a| matches!(a, mir_types::Atomic::TNamedObject { .. }))
            {
                let header_span = method.name.span;
                let (line, col_start) =
                    crate::diagnostics::offset_to_line_col(source, header_span.start, source_map);
                let (line_end, col_end) =
                    crate::diagnostics::offset_to_line_col(source, header_span.end, source_map);
                let header_location = mir_issues::Location {
                    file: file.clone(),
                    line,
                    line_end,
                    col_start,
                    col_end: crate::diagnostics::clamp_col_end(line, line_end, col_start, col_end),
                };
                for atomic in &doc_ty.types {
                    if let mir_types::Atomic::TNamedObject { fqcn: cls_fqcn, .. } = atomic {
                        // `static<T, ...>` (a templated late-static-binding return) can
                        // surface as a literal `TNamedObject("static")` rather than
                        // `TStaticObject` — a method-only shape a free function's
                        // return type can never produce, so this pseudo-name was
                        // never filtered before. `self`/`parent` guarded the same way
                        // for consistency, though only reachable via `@return` here.
                        if matches!(
                            crate::util::php_ident_lowercase(cls_fqcn.as_ref()).as_str(),
                            "self"
                                | "static"
                                | "parent"
                                | "template-type"
                                | "new"
                                | "offset-access"
                        ) {
                            continue;
                        }
                        if !crate::db::class_exists(
                            self.db,
                            crate::diagnostics::docblock_class_part(cls_fqcn.as_ref()),
                        ) {
                            all_issues.push(mir_issues::Issue::new(
                                mir_issues::IssueKind::UndefinedDocblockClass {
                                    name: cls_fqcn.to_string(),
                                },
                                header_location.clone(),
                            ));
                        } else if self.record_reference_locations {
                            self.db.record_reference_location(crate::db::RefLoc {
                                symbol_key: self.class_ref_key(cls_fqcn.as_ref()),
                                file: file.clone(),
                                line: header_location.line,
                                col_start: header_location.col_start,
                                col_end: header_location.col_end,
                            });
                        }
                    }
                }
            }
        }

        // `UndefinedDocblockClass`/`cls:` usage for a method's `@param` docblock
        // types — free functions get this via the identical block in
        // `emit_missing_fn_types`, methods never did. A param with no native
        // hint whose stored type is nonetheless present can only have gotten
        // that type from `@param`; reusing storage (rather than re-parsing the
        // raw docblock, as functions.rs does) means `@template`/`@psalm-type`
        // are already resolved exactly like the `@return` check above, with no
        // need to re-derive alias/template awareness by hand.
        if crate::util::declared_params_match(&params, &method.params) {
            let header_span = method.name.span;
            let (header_line, header_col_start) =
                crate::diagnostics::offset_to_line_col(source, header_span.start, source_map);
            let (header_line_end, header_col_end) =
                crate::diagnostics::offset_to_line_col(source, header_span.end, source_map);
            let header_location = mir_issues::Location {
                file: file.clone(),
                line: header_line,
                line_end: header_line_end,
                col_start: header_col_start,
                col_end: crate::diagnostics::clamp_col_end(
                    header_line,
                    header_line_end,
                    header_col_start,
                    header_col_end,
                ),
            };
            for (ast_param, stored_param) in method.params.iter().zip(params.iter()) {
                if ast_param.type_hint.is_some() {
                    continue;
                }
                let Some(doc_ty) = stored_param.ty.as_deref() else {
                    continue;
                };
                for atomic in &doc_ty.types {
                    if let mir_types::Atomic::TNamedObject { fqcn: cls_fqcn, .. } = atomic {
                        if crate::diagnostics::is_docblock_keyword(cls_fqcn.as_ref()) {
                            continue;
                        }
                        self.check_and_record_docblock_class_at(
                            cls_fqcn.as_ref(),
                            &header_location,
                            all_issues,
                        );
                    }
                }
            }
        }
    }

    /// `UndefinedDocblockClass`/`cls:` usage for class-level magic docblock
    /// tags — `@mixin`, `@property`/`@property-read`/`@property-write`, and
    /// `@method` — each of which names a class/interface/trait that must
    /// exist and is a real (virtual) reference to it. None of these tags
    /// correspond to a native AST member (`@mixin` names a class, and
    /// `@property`/`@method` are synthesized by the collector into
    /// `own_properties`/`own_methods` — see `add_docblock_members` — only
    /// when no real member of that name exists), so the per-member loop in
    /// `analyze_class_decl` over `decl.body.members` never sees them.
    /// Distinguishes synthesized members from real ones via
    /// `PropertyDef::from_docblock`/`MethodDef::is_virtual`, which a real
    /// declared member never sets.
    fn check_class_docblock_magic_members(
        &self,
        decl: &php_ast::owned::ClassDecl,
        fqcn: &str,
        file: &Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
        all_issues: &mut Vec<Issue>,
    ) {
        if self.mode != AnalysisMode::Full {
            return;
        }
        let Some(doc_comment) = &decl.doc_comment else {
            return;
        };
        let (line, col_start) =
            crate::diagnostics::offset_to_line_col(source, doc_comment.span.start, source_map);
        let (line_end, col_end) =
            crate::diagnostics::offset_to_line_col(source, doc_comment.span.end, source_map);
        let location = mir_issues::Location {
            file: file.clone(),
            line,
            line_end,
            col_start,
            col_end: crate::diagnostics::clamp_col_end(line, line_end, col_start, col_end),
        };

        let check_class_name_at =
            |cls_fqcn: &str, at: &mir_issues::Location, all_issues: &mut Vec<Issue>| {
                self.check_and_record_docblock_class_at(cls_fqcn, at, all_issues)
            };

        let type_class_names = |ty: &mir_types::Type| -> Vec<mir_types::Name> {
            ty.types
                .iter()
                .filter_map(|atomic| match atomic {
                    mir_types::Atomic::TNamedObject { fqcn, .. } => Some(*fqcn),
                    _ => None,
                })
                .collect()
        };

        let here = crate::db::Fqcn::from_str(self.db, fqcn);
        let Some(class) = crate::db::find_class_like(self.db, here) else {
            return;
        };

        let mixin_locations = class.mixin_locations();
        for (i, mixin_fqcn) in class.mixins().iter().enumerate() {
            let at = mixin_locations.get(i).unwrap_or(&location);
            check_class_name_at(mixin_fqcn.as_ref(), at, all_issues);
        }

        for (_local, _original, from_fqcn) in class.pending_import_types() {
            let at = docblock_tag_naming(
                file,
                source,
                source_map,
                doc_comment.span,
                from_fqcn.as_ref(),
            )
            .unwrap_or_else(|| location.clone());
            check_class_name_at(from_fqcn.as_ref(), &at, all_issues);
        }

        if let Some(props) = class.own_properties() {
            for prop in props.values().filter(|p| p.from_docblock) {
                let Some(ty) = prop.ty.as_deref() else {
                    continue;
                };
                let at = prop.location.as_ref().unwrap_or(&location);
                for cls_fqcn in type_class_names(ty) {
                    check_class_name_at(cls_fqcn.as_ref(), at, all_issues);
                }
            }
        }

        for method in class.own_methods().values().filter(|m| m.is_virtual) {
            let at = method.location.as_ref().unwrap_or(&location);
            if let Some(ret) = method.return_type.as_deref() {
                for cls_fqcn in type_class_names(ret) {
                    check_class_name_at(cls_fqcn.as_ref(), at, all_issues);
                }
            }
            for param in method.params.iter() {
                let Some(ty) = param.ty.as_deref() else {
                    continue;
                };
                for cls_fqcn in type_class_names(ty) {
                    check_class_name_at(cls_fqcn.as_ref(), at, all_issues);
                }
            }
        }
    }

    /// Shared `UndefinedDocblockClass`/`cls:` usage for a single docblock-only
    /// class name: emit the issue if it doesn't resolve to a real class/
    /// interface/trait/enum, otherwise record a reference at `location`.
    fn check_and_record_docblock_class_at(
        &self,
        cls_fqcn: &str,
        location: &mir_issues::Location,
        all_issues: &mut Vec<Issue>,
    ) {
        if crate::diagnostics::is_docblock_keyword(cls_fqcn) {
            return;
        }
        if !crate::db::class_exists(self.db, crate::diagnostics::docblock_class_part(cls_fqcn)) {
            all_issues.push(mir_issues::Issue::new(
                mir_issues::IssueKind::UndefinedDocblockClass {
                    name: cls_fqcn.to_string(),
                },
                location.clone(),
            ));
        } else if self.record_reference_locations {
            self.db.record_reference_location(crate::db::RefLoc {
                symbol_key: self.class_ref_key(cls_fqcn.as_ref()),
                file: location.file.clone(),
                line: location.line,
                col_start: location.col_start,
                col_end: location.col_end,
            });
        }
    }

    /// `UndefinedDocblockClass`/`cls:` usage for class names nested inside a
    /// generic type-argument list — `@extends Base<Arg>`, `@implements
    /// Iface<Arg>`, and a class's own `@template T of Bound` — none of which
    /// are walked by the plain extends/implements existence checks (those
    /// only look at the outer class/interface name itself, via
    /// `extends_type_args`/`implements_type_args`/`TemplateParam::bound`,
    /// which are already namespace/template-resolved at collection time —
    /// see `resolve_union`/`resolve_union_doc_with_templates` — so no
    /// qualification concern here, only the missing validation).
    pub(super) fn check_class_generic_type_args(
        &self,
        doc_comment: &Option<php_ast::owned::Comment>,
        fqcn: &str,
        file: &Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
        all_issues: &mut Vec<Issue>,
    ) {
        if self.mode != AnalysisMode::Full {
            return;
        }
        let Some(doc_comment) = doc_comment else {
            return;
        };
        let (line, col_start) =
            crate::diagnostics::offset_to_line_col(source, doc_comment.span.start, source_map);
        let (line_end, col_end) =
            crate::diagnostics::offset_to_line_col(source, doc_comment.span.end, source_map);
        let location = mir_issues::Location {
            file: file.clone(),
            line,
            line_end,
            col_start,
            col_end: crate::diagnostics::clamp_col_end(line, line_end, col_start, col_end),
        };

        let here = crate::db::Fqcn::from_str(self.db, fqcn);
        let Some(class_like) = crate::db::find_class_like(self.db, here) else {
            return;
        };

        // `extends_type_args`/`implements_type_args` are the concrete type
        // arguments THIS class/interface/trait passes to its parent/interfaces
        // — e.g. `class TypedList<T> implements Collection<T>` forwards its
        // own template param `T` positionally. Collected via plain
        // `resolve_union` (no template awareness — see the field docs), a
        // forwarded template name stays a bare `TNamedObject` instead of
        // becoming `TTemplateParam`, so it must be filtered out here or every
        // generic class/interface forwarding its own template param would
        // misreport it as an undefined class. Traits have no typed
        // extends/implements edges to check (only `template_params` bounds),
        // and enums can't declare `@template` at all in this codebase's model.
        let (template_params, mut names): (&[mir_codebase::definitions::TemplateParam], Vec<_>) =
            match &class_like {
                crate::db::ClassLike::Class(class) => {
                    let mut names = Vec::new();
                    for ty in class.extends_type_args.iter() {
                        collect_named_object_fqcns(ty, &mut names);
                    }
                    for (_iface, args) in class.implements_type_args.iter() {
                        for ty in args {
                            collect_named_object_fqcns(ty, &mut names);
                        }
                    }
                    (&class.template_params, names)
                }
                crate::db::ClassLike::Interface(iface) => {
                    let mut names = Vec::new();
                    for (_parent, args) in iface.extends_type_args.iter() {
                        for ty in args {
                            collect_named_object_fqcns(ty, &mut names);
                        }
                    }
                    (&iface.template_params, names)
                }
                crate::db::ClassLike::Trait(tr) => (&tr.template_params, Vec::new()),
                crate::db::ClassLike::Enum(_) => return,
            };
        let own_template_names: rustc_hash::FxHashSet<&str> =
            template_params.iter().map(|tp| tp.name.as_ref()).collect();
        for tp in template_params.iter() {
            if let Some(bound) = tp.bound.as_deref() {
                collect_named_object_fqcns(bound, &mut names);
            }
        }
        for cls_fqcn in names {
            if own_template_names.contains(cls_fqcn.as_ref()) {
                continue;
            }
            let at = docblock_tag_naming(
                file,
                source,
                source_map,
                doc_comment.span,
                cls_fqcn.as_ref(),
            )
            .unwrap_or_else(|| location.clone());
            self.check_and_record_docblock_class_at(cls_fqcn.as_ref(), &at, all_issues);
        }
    }

    /// Analyze one class-like member method: hint checks, optional parameter
    /// default-value analysis, FlowState construction, body statement
    /// analysis, unused-param/-var emission, optional return checks, and
    /// inference recording.
    ///
    /// Shared by class / trait / enum × plain / typed methods;
    /// [`MethodScopeCx`] captures the container-kind divergences, including
    /// issue emission *order*.
    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::needless_option_as_deref)]
    pub(super) fn analyze_method_scope(
        &self,
        method: &php_ast::owned::MethodDecl,
        member_span: &php_ast::Span,
        cx: &MethodScopeCx,
        file: &Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
        all_issues: &mut Vec<Issue>,
        mut all_symbols: Option<&mut Vec<ResolvedSymbol>>,
        type_envs: Option<&mut FxHashMap<crate::type_env::ScopeId, crate::type_env::TypeEnv>>,
    ) {
        use crate::flow_state::FlowState;
        use crate::stmt::StatementsAnalyzer;
        let fqcn: &str = cx.fqcn.as_ref();

        if let Some(only) = &self.only_method {
            if !method
                .name
                .as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(only))
            {
                return;
            }
        }

        if self.collect_navigation_facts {
            if let Some(name) = method.name.as_str() {
                let span = method.name.span;
                if span.end > span.start {
                    self.navigation_facts.borrow_mut().push(NavigationFact {
                        span,
                        expr_span: None,
                        name: crate::Name::method(cx.fqcn.clone(), name),
                    });
                }
            }
        }

        // Record the declaration name under a name-only key so
        // find-references with an unresolvable receiver (`$x->foo()` on an
        // untyped `$x`) can still surface matching declarations.
        if self.mode == AnalysisMode::Full {
            if let Some(name) = method.name.as_str() {
                let span = method.name.span;
                if span.end > span.start {
                    let (line, col_start) =
                        crate::diagnostics::offset_to_line_col(source, span.start, source_map);
                    let (_, col_end) =
                        crate::diagnostics::offset_to_line_col(source, span.end, source_map);
                    if self.record_reference_locations {
                        self.db.record_reference_location(crate::db::RefLoc {
                            symbol_key: Arc::from(format!(
                                "methdecl:{}",
                                crate::util::php_ident_lowercase(name)
                            )),
                            file: file.clone(),
                            line,
                            col_start,
                            col_end,
                        });
                    }
                }
            }
        }

        self.run_after_function_like_plugins(
            &super::plugin_hooks::FunctionLikeSite {
                name: method.name.as_str().unwrap_or(""),
                class: Some(fqcn),
                params: &method.params,
                declared: &|| {
                    crate::db::find_method_respecting_precedence(
                        self.db,
                        crate::db::Fqcn::from_str(self.db, fqcn),
                        method.name.as_str().unwrap_or(""),
                    )
                    .map(|(_, m)| m.params.clone())
                },
                span: *member_span,
            },
            file,
            source,
            source_map,
            all_issues,
        );
        let is_constructor = method
            .name
            .as_str()
            .is_some_and(|n| n.eq_ignore_ascii_case("__construct"));
        for param in method.params.iter() {
            if self.collect_navigation_facts
                && is_constructor
                && (param.modifiers.visibility.is_some() || param.modifiers.is_readonly)
            {
                let name = param.name.as_str().unwrap_or("");
                let span = param.name.span;
                if !name.is_empty() && span.end > span.start {
                    self.navigation_facts.borrow_mut().push(NavigationFact {
                        span,
                        expr_span: None,
                        name: crate::Name::property(fqcn, name),
                    });
                }
            }
            if let Some(hint) = &param.type_hint {
                self.check_and_record_type_hint_classes(
                    hint,
                    file,
                    source,
                    source_map,
                    all_issues,
                    self.collect_symbols
                        .then_some(all_symbols.as_deref_mut())
                        .flatten(),
                );
            }
        }
        if let Some(hint) = &method.return_type {
            self.check_and_record_type_hint_classes(
                hint,
                file,
                source,
                source_map,
                all_issues,
                self.collect_symbols
                    .then_some(all_symbols.as_deref_mut())
                    .flatten(),
            );
        }
        self.check_method_docblock_classes(method, fqcn, file, source, source_map, all_issues);

        if cx.analyze_param_defaults && method.params.iter().any(|p| p.default.is_some()) {
            let mut buf = self.issue_buffer();
            let mut sa = StatementsAnalyzer::new(
                self.db,
                file.clone(),
                source,
                source_map,
                &mut buf,
                all_symbols.as_deref_mut(),
                &self.navigation_facts,
                &self.resolved_navigation_facts,
                self.php_version,
                self.mode,
            );
            sa.collect_symbols = self.collect_symbols;
            sa.capture_symbol_types = self.capture_symbol_types;
            sa.codebase_symbols_only = self.codebase_symbols_only;
            sa.record_reference_locations = self.record_reference_locations;
            sa.collect_navigation_facts = self.collect_navigation_facts;
            sa.collect_resolved_navigation_facts = self.collect_resolved_navigation_facts;
            let mut default_ctx = FlowState::new();
            default_ctx.self_fqcn = Some(cx.fqcn.clone());
            default_ctx.parent_fqcn = cx.parent_fqcn.clone();
            default_ctx.static_fqcn = Some(cx.fqcn.clone());
            let method_name = method.name.as_str().unwrap_or("");
            let declared_params = crate::db::find_method_in_chain(
                self.db,
                crate::db::Fqcn::from_str(self.db, fqcn),
                method_name,
            )
            .map(|(_, storage)| storage.params.to_vec())
            .unwrap_or_default();
            for p in method.params.iter() {
                if let Some(default) = &p.default {
                    let mut ea = sa.expr_analyzer(&default_ctx);
                    let _ = ea.analyze(default, &mut default_ctx);
                    sa.check_param_default_range(
                        &format!("{fqcn}::{method_name}"),
                        p,
                        &declared_params,
                    );
                }
            }
            drop(sa);
            if self.mode == AnalysisMode::Full {
                all_issues.extend(buf.into_all_issues());
            }
        }

        let Some(body) = &method.body else {
            let here = crate::db::Fqcn::from_str(self.db, fqcn);
            let name = method.name.as_str().unwrap_or("");
            if let Some(declared) = crate::db::find_method_in_class(self.db, here, name) {
                self.check_and_record_throws_classes(
                    &declared.throws,
                    method.name.span,
                    file,
                    source,
                    source_map,
                    all_issues,
                );
            }
            return;
        };
        let method_name = method.name.as_str().unwrap_or("");

        if method_name == "__construct" && self.mode == AnalysisMode::Full {
            for param in method.params.iter() {
                if param.modifiers.visibility.is_some() && param.type_hint.is_none() {
                    // Typed by `@param`, or readonly (the parser's `untyped-readonly-property`).
                    let typed_or_readonly = param
                        .name
                        .as_str()
                        .filter(|n| !n.is_empty())
                        .and_then(|n| {
                            crate::db::find_property_in_class(
                                self.db,
                                crate::db::Fqcn::from_str(self.db, fqcn),
                                n,
                            )
                        })
                        .is_some_and(|def| def.ty.is_some() || def.has_native_readonly);
                    if typed_or_readonly
                        || param.modifiers.is_readonly
                        || param
                            .name
                            .as_str()
                            .is_some_and(|n| self.overrides_untyped_parent_property(fqcn, n))
                    {
                        continue;
                    }
                    let prop_name = param.name.as_str().unwrap_or("").to_string();
                    let (line, col_start) = crate::diagnostics::offset_to_line_col(
                        source,
                        crate::parser::skip_leading_attributes(source, param.span.start),
                        source_map,
                    );
                    let (line_end, col_end) =
                        crate::diagnostics::offset_to_line_col(source, param.span.end, source_map);
                    all_issues.push(mir_issues::Issue::new(
                        mir_issues::IssueKind::MissingPropertyType {
                            class: fqcn.to_string(),
                            property: prop_name,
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
                }
            }
        }

        if method_name == "__construct" {
            for param in method.params.iter() {
                if param.modifiers.visibility.is_none() || param.hooks.is_empty() {
                    continue;
                }
                let property_name = param.name.as_str().unwrap_or("").trim_start_matches('$');
                let property_ty = crate::db::find_property_in_class(
                    self.db,
                    crate::db::Fqcn::from_str(self.db, fqcn),
                    property_name,
                )
                .and_then(|def| def.ty.as_deref().cloned())
                .or_else(|| {
                    param
                        .type_hint
                        .as_ref()
                        .map(|hint| crate::parser::type_from_hint_owned(hint, Some(fqcn)))
                });
                self.analyze_property_hooks(
                    &param.hooks,
                    property_name,
                    property_ty,
                    fqcn,
                    cx.parent_fqcn.clone(),
                    file,
                    source,
                    source_map,
                    all_issues,
                    all_symbols.as_deref_mut(),
                );
            }
        }

        let (params, return_ty, template_params, declared_throws) =
            method_chain_signature(self.db, file.as_ref(), fqcn, method_name);

        self.check_and_record_throws_classes(
            &declared_throws,
            method.name.span,
            file,
            source,
            source_map,
            all_issues,
        );

        // A docblock @return that conflicts with the native hint must not
        // make the method's own valid `return` statements look invalid — the
        // native hint is runtime truth. This only affects body-statement
        // checking below; MismatchingDocblockReturnType (computed elsewhere)
        // still compares against the raw, unfiltered docblock value.
        let return_ty = super::return_ty_for_body_check(
            self.db,
            file.as_ref(),
            return_ty,
            method.return_type.as_ref(),
            Some(fqcn),
        );
        let declared_return = return_ty.clone();
        let is_ctor = cx.detect_ctor && method_name == "__construct";
        let templates: Option<&[mir_codebase::definitions::TemplateParam]> = if cx.with_templates {
            Some(&template_params)
        } else {
            None
        };
        let mut ctx = FlowState::for_method_with_templates(
            &crate::subtype::canonical_params(self.db, &params),
            return_ty,
            declared_throws,
            Some(cx.fqcn.clone()),
            cx.parent_fqcn.clone(),
            Some(cx.fqcn.clone()),
            cx.strict_types,
            is_ctor,
            method.modifiers.is_static,
            templates,
        );
        if let Some(class_templates) = crate::db::declared_template_params(self.db, fqcn) {
            ctx.add_class_templates(&class_templates);
        }
        ctx.fn_throws_void = crate::db::find_method_in_class(
            self.db,
            crate::db::Fqcn::from_str(self.db, fqcn),
            method_name,
        )
        .is_some_and(|m| m.throws_void);
        ctx.current_method_name = Some(Arc::from(method_name));

        // Set is_in_pure_fn if the method is annotated @pure,
        // is_in_immutable_method if it's annotated @psalm-mutation-free, and
        // is_in_external_mutation_free_method if annotated @psalm-external-mutation-free.
        if let Some((_, method_storage)) = crate::db::find_method_in_chain(
            self.db,
            crate::db::Fqcn::from_str(self.db, fqcn),
            &method_name.to_ascii_lowercase(),
        ) {
            ctx.is_in_pure_fn = crate::db::method_is_pure_in_chain(
                self.db,
                crate::db::Fqcn::from_str(self.db, fqcn),
                &method_name.to_ascii_lowercase(),
            );
            // @pure implies no side effects at all, including no `$this`
            // mutation, so it sets this flag alongside
            // @mutation-free/@psalm-immutable.
            if !is_ctor && (method_storage.is_mutation_free || ctx.is_in_pure_fn) {
                ctx.is_in_immutable_method = true;
            }
            if !is_ctor && method_storage.is_external_mutation_free {
                ctx.is_in_external_mutation_free_method = true;
            }
        }

        // Set is_in_immutable_method for non-constructor methods of @psalm-immutable
        // classes (own declaration, or inherited from an ancestor). Static methods
        // are exempt: immutability covers instance state only.
        if !is_ctor && !method.modifiers.is_static && crate::db::class_is_immutable(self.db, fqcn) {
            ctx.is_in_immutable_method = true;
        }
        // An immutable constructor may initialize `$this` but not mutate its arguments,
        // which callers rely on when constructing it from an immutable context.
        if is_ctor && crate::db::class_is_immutable(self.db, fqcn) {
            ctx.is_in_immutable_ctor = true;
        }

        seed_param_locations(&mut ctx, &method.params, source, source_map);
        keep_native_class_hints(&mut ctx, &method.params, self.db, file);
        crate::taint::seed_param_labels(&mut ctx, &params, &body.stmts, self.summarize_taint);
        // A summary stays about the arguments: callers of an action pass their own values.
        if self.db.taint_analysis() && !self.summarize_taint {
            crate::taint::seed_form_request_rules(&mut ctx, &params, self.db);
            if let Some(name) = method.name.as_str() {
                crate::frameworks::wordpress::seed_handler_args(
                    &mut ctx,
                    self.db,
                    file,
                    &crate::frameworks::wordpress::method_handler(fqcn, name),
                );
            }
            for name in crate::taint::route_params(method, fqcn, self.db, file) {
                ctx.taint_var(name, crate::taint::ROUTE_PARAM_TAINT);
                ctx.mark_value_origin(name, crate::flow_state::ValueOrigin::RequestInput);
            }
            let public = matches!(
                method.modifiers.visibility,
                None | Some(php_ast::ast::Visibility::Public)
            );
            if self.db.public_api_taint() && public {
                for name in crate::taint::public_api_params(&method.params) {
                    ctx.taint_var(name, crate::taint::Taint::ALL);
                }
            }
        }
        let prop_labels = if method.modifiers.is_static {
            Vec::new()
        } else {
            crate::taint::seed_prop_labels(&mut ctx, &params, &body.stmts, self.db, file)
        };
        crate::taint::seed_object_guards(
            &mut ctx,
            &params,
            &prop_labels,
            &body.stmts,
            self.db,
            file,
        );
        record_param_symbols(
            all_symbols.as_deref_mut(),
            file,
            &method.params,
            &ctx,
            self.collect_symbols,
            self.capture_symbol_types,
            self.codebase_symbols_only,
        );

        // Promoted constructor properties are implicitly assigned on every
        // call — seed them as definitely-assigned before the body runs so
        // the definite-assignment check below never flags them.
        if is_ctor {
            for param in method.params.iter() {
                if param.modifiers.visibility.is_some() {
                    if let Some(name) = param.name.as_str() {
                        ctx.mark_this_prop_assigned(name);
                    }
                }
            }
        }

        let mut buf = self.issue_buffer();
        let mut sa = StatementsAnalyzer::new(
            self.db,
            file.clone(),
            source,
            source_map,
            &mut buf,
            all_symbols.as_deref_mut(),
            &self.navigation_facts,
            &self.resolved_navigation_facts,
            self.php_version,
            self.mode,
        );
        sa.collect_symbols = self.collect_symbols;
        sa.capture_symbol_types = self.capture_symbol_types;
        sa.codebase_symbols_only = self.codebase_symbols_only;
        sa.collect_navigation_facts = self.collect_navigation_facts;
        sa.collect_resolved_navigation_facts = self.collect_resolved_navigation_facts;
        sa.taint_summary.prop_labels = prop_labels.clone();
        if is_ctor {
            for param in method
                .params
                .iter()
                .filter(|p| p.modifiers.visibility.is_some())
            {
                let name = param.name.as_str().unwrap_or("");
                ctx.set_prop_taint("this", name, ctx.var_taint(name));
                sa.taint_summary
                    .note_prop_overwrite(crate::db::taint_sources::prop_key(name, false));
            }
        }
        ctx.is_generator = body_has_yield(&body.stmts);
        sa.analyze_stmts(&body.stmts, &mut ctx);
        let inferred = merge_return_types(&sa.return_types, ctx.diverges);
        let inferred = if sa.yielded_types.is_empty() {
            inferred
        } else {
            build_generator_return_type(&sa.yielded_types, inferred)
        };
        let body_diverges = ctx.diverges;

        // Infer a type for properties with no native type hint and no `@var`
        // docblock from what the constructor directly assigned them — reuses
        // `prop_refined`'s already-resolved RHS type rather than
        // re-inferring it. Only the (InferenceOnly-mode) declaring analysis
        // records this; `record_property_inference` itself gates on mode.
        // Like `prop_refined`, a property assigned only on some branches may
        // be absent here (merge_branches drops a refinement not present on
        // every path) — that's fine, it just means no signal to record.
        if is_ctor {
            let this_sym = mir_types::Name::from("this");
            for ((obj, prop_sym), refined_ty) in ctx.prop_refined.iter() {
                if *obj != this_sym {
                    continue;
                }
                let prop_name = prop_sym.as_str();
                if let Some((owner, p)) = crate::db::find_property_in_chain(
                    self.db,
                    crate::db::Fqcn::from_str(self.db, fqcn),
                    prop_name,
                ) {
                    if p.ty.is_none() {
                        self.record_property_inference(owner.as_ref(), prop_name, refined_ty);
                    }
                }
            }
        }

        // Constructor definite-assignment: a native-typed, non-nullable,
        // default-less property declared directly on this class must be
        // assigned on every reachable exit path, or a read afterward throws
        // PHP's "must not be accessed before initialization". Skipped
        // entirely if the body never reaches its end (every path already
        // returns/throws) or if `$this` may have reached a call this
        // analysis can't see into (a delegating init helper it can't verify
        // actually assigns the property). Only the class's OWN properties
        // are checked — an inherited property is the declaring ancestor's
        // constructor's concern, not this one's.
        if is_ctor && self.mode == AnalysisMode::Full && !body_diverges && !ctx.this_escaped_to_call
        {
            if let Some(class) =
                crate::db::find_class_like(self.db, crate::db::Fqcn::from_str(self.db, fqcn))
            {
                if let Some(props) = class.own_properties() {
                    for (prop_name, p) in props.iter() {
                        // A get-only hooked property is virtual: it has no backing
                        // storage and can never be assigned, so it can't be "left
                        // uninitialized". A property with a `set` hook is backed
                        // and still requires init.
                        let requires_init = p.has_native_type
                            && !p.get_only_hook
                            && p.default.is_none()
                            && p.ty.as_deref().is_some_and(|ty| !ty.is_nullable());
                        if !requires_init {
                            continue;
                        }
                        if ctx
                            .assigned_this_props
                            .contains(&mir_types::Name::from(prop_name.as_ref()))
                        {
                            continue;
                        }
                        let name_span = method.name.span;
                        let (line, col_start) = crate::diagnostics::offset_to_line_col(
                            source,
                            name_span.start,
                            source_map,
                        );
                        let (line_end, col_end) = crate::diagnostics::offset_to_line_col(
                            source,
                            name_span.end,
                            source_map,
                        );
                        all_issues.push(mir_issues::Issue::new(
                            mir_issues::IssueKind::PropertyPossiblyUninitialized {
                                class: fqcn.to_string(),
                                property: prop_name.to_string(),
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
                    }
                }
            }
        }

        let mut taint_summary =
            crate::taint::finish_summary(&mut sa.taint_summary, &ctx, sa.source);
        taint_summary.prop_labels = prop_labels;
        if crate::taint::authenticates_payload(fqcn, &method_name.to_ascii_lowercase()) {
            taint_summary.forget_param(0);
        }
        drop(sa);

        if let Some(type_envs) = type_envs {
            type_envs.insert(
                crate::type_env::ScopeId::Method {
                    class: cx.fqcn.clone(),
                    method: Arc::from(method_name),
                },
                crate::type_env::TypeEnv::new(ctx.vars.clone()),
            );
        }

        // A method also declared by a parent class, interface, or trait must
        // keep at least that many params regardless of whether this
        // override's body happens to use them all (e.g. a no-op
        // `NullLogger::log()` implementing `LoggerInterface::log()`) — see
        // `emit_unused_params`'s doc comment. PHP does not enforce
        // constructor signature compatibility, so `__construct` is exempt.
        let contract_param_count = if method_name == "__construct" {
            0
        } else {
            crate::db::class_ancestors_by_fqcn(self.db, crate::db::Fqcn::from_str(self.db, fqcn))
                .iter()
                .skip(1)
                .filter_map(|anc| {
                    crate::db::find_method_in_class(
                        self.db,
                        crate::db::Fqcn::from_str(self.db, anc.as_ref()),
                        method_name,
                    )
                })
                .map(|m| m.params.iter().filter(|p| p.name.as_ref() != "...").count())
                .max()
                .unwrap_or(0)
        };
        if self.mode == AnalysisMode::Full {
            emit_unused_params(
                &params,
                &ctx,
                method_name,
                file,
                all_issues,
                contract_param_count,
            );
            emit_unused_variables(&ctx, file, all_issues);
            all_issues.extend(buf.into_all_issues());
        }

        if cx.check_returns && self.mode == AnalysisMode::Full && !is_ctor && !ctx.is_generator {
            crate::diagnostics::check_missing_return(
                declared_return.as_ref(),
                body_diverges,
                method
                    .return_type
                    .as_ref()
                    .map_or(&body.span, |hint| &hint.span),
                file,
                source,
                source_map,
                all_issues,
            );
        }

        if cx.check_returns
            && self.mode == AnalysisMode::Full
            && method_name.eq_ignore_ascii_case("__tostring")
        {
            crate::diagnostics::check_to_string_return(
                fqcn,
                declared_return.as_ref(),
                &inferred,
                &body.span,
                file,
                source,
                source_map,
                all_issues,
            );
        }

        self.record_method_inference(fqcn, method_name, &inferred);
        self.record_method_taint(fqcn, method_name, taint_summary);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn analyze_class_decl(
        &self,
        decl: &php_ast::owned::ClassDecl,
        file: &Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
        all_issues: &mut Vec<Issue>,
        mut all_symbols: Option<&mut Vec<ResolvedSymbol>>,
        guards: &rustc_hash::FxHashSet<std::sync::Arc<str>>,
    ) {
        // Inferring one method needs only its body: class-level checks report
        // issues and references, which this mode discards.
        let one_method = self.mode == AnalysisMode::InferenceOnly && self.only_method.is_some();
        if !one_method {
            let mut resolved_navigation_facts = self.resolved_navigation_facts.borrow_mut();
            crate::attributes::check_class_attributes(
                decl,
                self.db,
                file,
                source,
                source_map,
                all_issues,
                self.mode == AnalysisMode::Full,
                self.collect_symbols
                    .then_some(all_symbols.as_deref_mut())
                    .flatten(),
                self.collect_resolved_navigation_facts
                    .then_some(&mut *resolved_navigation_facts),
            );
        }

        let class_name_owned = decl
            .name
            .as_ref()
            .and_then(|i| i.as_str())
            .unwrap_or("<anonymous>")
            .to_string();
        let class_name = class_name_owned.as_str();
        let resolved = super::declared_class_like_fqcn(
            self.db,
            file.as_ref(),
            class_name,
            decl.body.span.start,
            source,
            source_map,
        );
        let fqcn: &str = &resolved;
        if let Some(ident) = &decl.name {
            self.push_decl_name_fact(ident, crate::Name::class(fqcn));
        }
        let here = crate::db::Fqcn::from_str(self.db, fqcn);
        let parent_fqcn =
            crate::db::find_class_like(self.db, here).and_then(|c| c.parent().cloned());

        if one_method {
            let scope_cx = MethodScopeCx {
                fqcn: Arc::from(fqcn),
                parent_fqcn,
                detect_ctor: true,
                with_templates: true,
                check_returns: true,
                analyze_param_defaults: true,
                strict_types: crate::body_analysis::is_strict_types_file(source),
            };
            for member in decl.body.members.iter() {
                if let php_ast::owned::ClassMemberKind::Method(method) = &member.kind {
                    self.analyze_method_scope(
                        method,
                        &member.span,
                        &scope_cx,
                        file,
                        source,
                        source_map,
                        all_issues,
                        all_symbols.as_deref_mut(),
                        None,
                    );
                }
            }
            return;
        }

        if let Some(parent) = &decl.extends {
            let parent_resolved = crate::ast_ext::resolve_ast_name(parent, self.db, file.as_ref());
            if !guards.contains(parent_resolved.as_str()) {
                let mut navigation_facts = self.navigation_facts.borrow_mut();
                let mut resolved_navigation_facts = self.resolved_navigation_facts.borrow_mut();
                crate::diagnostics::check_name_class_for_extends(
                    parent,
                    self.db,
                    file,
                    source,
                    source_map,
                    all_issues,
                    self.php_version,
                    self.mode == AnalysisMode::Full,
                    self.collect_symbols
                        .then_some(all_symbols.as_deref_mut())
                        .flatten(),
                    self.collect_navigation_facts
                        .then_some(&mut *navigation_facts),
                    self.collect_resolved_navigation_facts
                        .then_some(&mut *resolved_navigation_facts),
                );
            }
            if decl.name.is_some() {
                crate::diagnostics::check_extends_class_like_kind(
                    parent, fqcn, self.db, file, source, source_map, all_issues,
                );
            }
        }
        for iface in decl.implements.iter() {
            let iface_resolved = crate::ast_ext::resolve_ast_name(iface, self.db, file.as_ref());
            if !guards.contains(iface_resolved.as_str()) {
                let mut resolved_navigation_facts = self.resolved_navigation_facts.borrow_mut();
                check_name_class(
                    iface,
                    self.db,
                    file,
                    source,
                    source_map,
                    all_issues,
                    self.php_version,
                    self.mode == AnalysisMode::Full,
                    self.collect_symbols
                        .then_some(all_symbols.as_deref_mut())
                        .flatten(),
                    self.collect_resolved_navigation_facts
                        .then_some(&mut *resolved_navigation_facts),
                );
            }
        }
        if decl.name.is_some() {
            crate::diagnostics::check_interface_list(
                &decl.implements,
                crate::diagnostics::InterfaceListOwner::Class,
                fqcn,
                self.db,
                file,
                source,
                source_map,
                all_issues,
            );
            crate::diagnostics::check_trait_adaptations(
                decl.body.members.iter().filter_map(|m| match &m.kind {
                    php_ast::owned::ClassMemberKind::TraitUse(tu) => Some(tu),
                    _ => None,
                }),
                fqcn,
                self.db,
                file,
                source,
                source_map,
                all_issues,
            );
        }

        self.record_trait_alias_method_refs(decl, file, source, source_map);

        self.check_class_docblock_magic_members(decl, fqcn, file, source, source_map, all_issues);
        if self.mode == AnalysisMode::Full {
            crate::frameworks::controller_access::check_controller(
                decl,
                fqcn,
                self.db,
                file,
                |method, handler| {
                    let span = method.name.span;
                    let (line, col_start) =
                        crate::diagnostics::offset_to_line_col(source, span.start, source_map);
                    let (line_end, col_end) =
                        crate::diagnostics::offset_to_line_col(source, span.end, source_map);
                    all_issues.push(mir_issues::Issue::new(
                        mir_issues::IssueKind::MissingAuthorizationCheck {
                            handler,
                            missing: "an authorization check ($this->authorize(), a policy, can middleware or #[IsGranted]) for the record the URL selects".to_string(),
                            who: "any user who can reach the route".to_string(),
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
                },
            );
        }
        self.check_class_generic_type_args(
            &decl.doc_comment,
            fqcn,
            file,
            source,
            source_map,
            all_issues,
        );

        let scope_cx = MethodScopeCx {
            fqcn: Arc::from(fqcn),
            parent_fqcn: parent_fqcn.clone(),
            detect_ctor: true,
            with_templates: true,
            check_returns: true,
            analyze_param_defaults: true,
            strict_types: crate::body_analysis::is_strict_types_file(source),
        };
        for member in decl.body.members.iter() {
            if let php_ast::owned::ClassMemberKind::Property(prop) = &member.kind {
                self.check_property_member(
                    prop,
                    &member.span,
                    fqcn,
                    file,
                    source,
                    source_map,
                    all_issues,
                );
                // Property initializers are constant expressions outside any
                // body flow; analyze them (mirroring method param defaults)
                // so `Widget::class`-style defaults record references.
                if let Some(default) = &prop.default {
                    use crate::flow_state::FlowState;
                    use crate::stmt::StatementsAnalyzer;
                    let mut default_ctx = FlowState::new();
                    default_ctx.self_fqcn = Some(scope_cx.fqcn.clone());
                    default_ctx.parent_fqcn = scope_cx.parent_fqcn.clone();
                    default_ctx.static_fqcn = Some(scope_cx.fqcn.clone());
                    default_ctx.strict_types = scope_cx.strict_types;
                    let mut buf = self.issue_buffer();
                    let mut sa = StatementsAnalyzer::new(
                        self.db,
                        file.clone(),
                        source,
                        source_map,
                        &mut buf,
                        all_symbols.as_deref_mut(),
                        &self.navigation_facts,
                        &self.resolved_navigation_facts,
                        self.php_version,
                        self.mode,
                    );
                    sa.collect_symbols = self.collect_symbols;
                    sa.capture_symbol_types = self.capture_symbol_types;
                    sa.codebase_symbols_only = self.codebase_symbols_only;
                    sa.collect_navigation_facts = self.collect_navigation_facts;
                    sa.collect_resolved_navigation_facts = self.collect_resolved_navigation_facts;
                    let mut ea = sa.expr_analyzer(&default_ctx);
                    let default_ty = ea.analyze(default, &mut default_ctx);
                    sa.check_property_default_range(fqcn, prop.name.as_str(), default);
                    if let Some(kind) = sa.property_default_type_issue(
                        fqcn,
                        prop,
                        &decl.body.members,
                        default,
                        &default_ty,
                    ) {
                        sa.add_issue_at(kind, default.span);
                    }
                    drop(sa);
                    if self.mode == AnalysisMode::Full {
                        all_issues.extend(buf.into_all_issues());
                    }
                }
                if !prop.hooks.is_empty() {
                    let property_ty = crate::db::find_property_in_class(
                        self.db,
                        crate::db::Fqcn::from_str(self.db, fqcn),
                        prop.name.as_str().unwrap_or(""),
                    )
                    .and_then(|def| def.ty.as_deref().cloned())
                    .or_else(|| {
                        prop.type_hint
                            .as_ref()
                            .map(|hint| crate::parser::type_from_hint_owned(hint, Some(fqcn)))
                    });
                    self.analyze_property_hooks(
                        &prop.hooks,
                        prop.name.as_str().unwrap_or(""),
                        property_ty,
                        fqcn,
                        parent_fqcn.clone(),
                        file,
                        source,
                        source_map,
                        all_issues,
                        all_symbols.as_deref_mut(),
                    );
                }
                continue;
            }
            let php_ast::owned::ClassMemberKind::Method(method) = &member.kind else {
                if let php_ast::owned::ClassMemberKind::ClassConst(c) = &member.kind {
                    self.record_class_const_decl(c, fqcn, file, source, source_map);
                    self.analyze_class_const_value(
                        c,
                        Some(&decl.body.members),
                        &scope_cx,
                        file,
                        source,
                        source_map,
                        all_issues,
                    );
                }
                continue;
            };
            self.analyze_method_scope(
                method,
                &member.span,
                &scope_cx,
                file,
                source,
                source_map,
                all_issues,
                all_symbols.as_deref_mut(),
                None,
            );
        }

        self.check_trait_constraints(fqcn, file, all_issues);
    }

    fn record_trait_alias_method_refs(
        &self,
        decl: &php_ast::owned::ClassDecl,
        file: &Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
    ) {
        if self.mode != AnalysisMode::Full {
            return;
        }
        for member in decl.body.members.iter() {
            let php_ast::owned::ClassMemberKind::TraitUse(tu) = &member.kind else {
                continue;
            };
            let used_traits: Vec<Arc<str>> = tu
                .traits
                .iter()
                .map(|name| {
                    Arc::from(crate::ast_ext::resolve_ast_name(
                        name,
                        self.db,
                        file.as_ref(),
                    ))
                })
                .collect();
            for adaptation in tu.adaptations.iter() {
                let php_ast::owned::TraitAdaptationKind::Alias {
                    trait_name, method, ..
                } = &adaptation.kind
                else {
                    continue;
                };
                let method_name = crate::parser::name_to_string_owned(method);
                let method_lower = crate::util::php_ident_lowercase(&method_name);
                let candidates: Vec<Arc<str>> = if let Some(trait_name) = trait_name {
                    vec![Arc::from(crate::ast_ext::resolve_ast_name(
                        trait_name,
                        self.db,
                        file.as_ref(),
                    ))]
                } else {
                    used_traits.clone()
                };
                for trait_fqcn in candidates {
                    let here = crate::db::Fqcn::from_str(self.db, trait_fqcn.as_ref());
                    if crate::db::find_method_in_class(self.db, here, &method_lower).is_none() {
                        continue;
                    }
                    let key = self.method_ref_key(trait_fqcn.as_ref(), &method_lower);
                    self.record_ref_span(key, file, source, source_map, method.span);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn analyze_class_decl_typed(
        &self,
        decl: &php_ast::owned::ClassDecl,
        file: &Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
        all_issues: &mut Vec<Issue>,
        type_envs: &mut FxHashMap<crate::type_env::ScopeId, crate::type_env::TypeEnv>,
        all_symbols: &mut Vec<ResolvedSymbol>,
        guards: &rustc_hash::FxHashSet<std::sync::Arc<str>>,
    ) {
        {
            let mut resolved_navigation_facts = self.resolved_navigation_facts.borrow_mut();
            crate::attributes::check_class_attributes(
                decl,
                self.db,
                file,
                source,
                source_map,
                all_issues,
                self.mode == AnalysisMode::Full,
                Some(&mut *all_symbols),
                self.collect_resolved_navigation_facts
                    .then_some(&mut *resolved_navigation_facts),
            );
        }

        let class_name_owned = decl
            .name
            .as_ref()
            .and_then(|i| i.as_str())
            .unwrap_or("<anonymous>")
            .to_string();
        let class_name = class_name_owned.as_str();
        let resolved = super::declared_class_like_fqcn(
            self.db,
            file.as_ref(),
            class_name,
            decl.body.span.start,
            source,
            source_map,
        );
        let fqcn: &str = &resolved;
        let here = crate::db::Fqcn::from_str(self.db, fqcn);
        let parent_fqcn =
            crate::db::find_class_like(self.db, here).and_then(|c| c.parent().cloned());

        if let Some(parent) = &decl.extends {
            let parent_resolved = crate::ast_ext::resolve_ast_name(parent, self.db, file.as_ref());
            if !guards.contains(parent_resolved.as_str()) {
                let mut navigation_facts = self.navigation_facts.borrow_mut();
                let mut resolved_navigation_facts = self.resolved_navigation_facts.borrow_mut();
                crate::diagnostics::check_name_class_for_extends(
                    parent,
                    self.db,
                    file,
                    source,
                    source_map,
                    all_issues,
                    self.php_version,
                    self.mode == AnalysisMode::Full,
                    self.collect_symbols.then_some(&mut *all_symbols),
                    self.collect_navigation_facts
                        .then_some(&mut *navigation_facts),
                    self.collect_resolved_navigation_facts
                        .then_some(&mut *resolved_navigation_facts),
                );
            }
            if decl.name.is_some() {
                crate::diagnostics::check_extends_class_like_kind(
                    parent, fqcn, self.db, file, source, source_map, all_issues,
                );
            }
        }
        for iface in decl.implements.iter() {
            let iface_resolved = crate::ast_ext::resolve_ast_name(iface, self.db, file.as_ref());
            if !guards.contains(iface_resolved.as_str()) {
                let mut resolved_navigation_facts = self.resolved_navigation_facts.borrow_mut();
                check_name_class(
                    iface,
                    self.db,
                    file,
                    source,
                    source_map,
                    all_issues,
                    self.php_version,
                    self.mode == AnalysisMode::Full,
                    self.collect_symbols.then_some(&mut *all_symbols),
                    self.collect_resolved_navigation_facts
                        .then_some(&mut *resolved_navigation_facts),
                );
            }
        }
        if decl.name.is_some() {
            crate::diagnostics::check_interface_list(
                &decl.implements,
                crate::diagnostics::InterfaceListOwner::Class,
                fqcn,
                self.db,
                file,
                source,
                source_map,
                all_issues,
            );
            crate::diagnostics::check_trait_adaptations(
                decl.body.members.iter().filter_map(|m| match &m.kind {
                    php_ast::owned::ClassMemberKind::TraitUse(tu) => Some(tu),
                    _ => None,
                }),
                fqcn,
                self.db,
                file,
                source,
                source_map,
                all_issues,
            );
        }

        self.check_class_docblock_magic_members(decl, fqcn, file, source, source_map, all_issues);
        self.check_class_generic_type_args(
            &decl.doc_comment,
            fqcn,
            file,
            source,
            source_map,
            all_issues,
        );

        let scope_cx = MethodScopeCx {
            fqcn: Arc::from(fqcn),
            parent_fqcn: parent_fqcn.clone(),
            detect_ctor: true,
            with_templates: false,
            check_returns: false,
            analyze_param_defaults: true,
            strict_types: crate::body_analysis::is_strict_types_file(source),
        };
        for member in decl.body.members.iter() {
            if let php_ast::owned::ClassMemberKind::Property(prop) = &member.kind {
                self.check_property_member(
                    prop,
                    &member.span,
                    fqcn,
                    file,
                    source,
                    source_map,
                    all_issues,
                );
                if !prop.hooks.is_empty() {
                    let property_ty = crate::db::find_property_in_class(
                        self.db,
                        crate::db::Fqcn::from_str(self.db, fqcn),
                        prop.name.as_str().unwrap_or(""),
                    )
                    .and_then(|def| def.ty.as_deref().cloned())
                    .or_else(|| {
                        prop.type_hint
                            .as_ref()
                            .map(|hint| crate::parser::type_from_hint_owned(hint, Some(fqcn)))
                    });
                    self.analyze_property_hooks(
                        &prop.hooks,
                        prop.name.as_str().unwrap_or(""),
                        property_ty,
                        fqcn,
                        parent_fqcn.clone(),
                        file,
                        source,
                        source_map,
                        all_issues,
                        Some(all_symbols),
                    );
                }
                continue;
            }
            let php_ast::owned::ClassMemberKind::Method(method) = &member.kind else {
                if let php_ast::owned::ClassMemberKind::ClassConst(c) = &member.kind {
                    self.record_class_const_decl(c, fqcn, file, source, source_map);
                    self.analyze_class_const_value(
                        c,
                        Some(&decl.body.members),
                        &scope_cx,
                        file,
                        source,
                        source_map,
                        all_issues,
                    );
                }
                continue;
            };
            self.analyze_method_scope(
                method,
                &member.span,
                &scope_cx,
                file,
                source,
                source_map,
                all_issues,
                Some(all_symbols),
                Some(&mut *type_envs),
            );
        }

        self.check_trait_constraints(fqcn, file, all_issues);
    }

    /// Emit `InvalidTraitUse` issues if this class/enum violates any
    /// `@psalm-require-extends` / `@psalm-require-implements` constraint declared
    /// on the traits it uses, or (for an enum) consumes a trait that declares an
    /// instance property — enums may use traits but cannot carry extra state
    /// beyond their cases, so a trait instance property is a hard PHP fatal.
    pub(super) fn check_trait_constraints(
        &self,
        fqcn: &str,
        file: &Arc<str>,
        all_issues: &mut Vec<Issue>,
    ) {
        let here = crate::db::Fqcn::from_str(self.db, fqcn);
        let Some(class) = crate::db::find_class_like(self.db, here) else {
            return;
        };
        let trait_list: Vec<Arc<str>> = class.class_traits().to_vec();
        let trait_locs: Vec<(Arc<str>, mir_types::Location)> = class.trait_use_locations().to_vec();
        let class_all_parents = crate::db::class_ancestors_by_fqcn(self.db, here);

        for trait_fqcn in trait_list.iter() {
            let tr_short: Arc<str> = trait_fqcn
                .rsplit('\\')
                .next()
                .map(Arc::from)
                .unwrap_or_else(|| trait_fqcn.clone());

            let make_loc = || {
                trait_locs
                    .iter()
                    .find(|(f, _)| f.as_ref() == trait_fqcn.as_ref())
                    .map(|(_, loc)| mir_issues::Location {
                        file: loc.file.clone(),
                        line: loc.line,
                        line_end: loc.line_end,
                        col_start: loc.col_start,
                        col_end: loc.col_end,
                    })
                    .unwrap_or_else(|| mir_issues::Location {
                        file: file.clone(),
                        line: 1,
                        line_end: 1,
                        col_start: 0,
                        col_end: 0,
                    })
            };

            let trait_here = crate::db::Fqcn::from_str(self.db, trait_fqcn.as_ref());
            let trait_class = match crate::db::find_class_like(self.db, trait_here) {
                None => {
                    all_issues.push(mir_issues::Issue::new(
                        mir_issues::IssueKind::UndefinedTrait {
                            name: trait_fqcn.to_string(),
                        },
                        make_loc(),
                    ));
                    continue;
                }
                Some(c) => c,
            };

            if self.mode == AnalysisMode::Full && self.record_reference_locations {
                let loc = make_loc();
                self.db.record_reference_location(crate::db::RefLoc {
                    symbol_key: self.class_ref_key(trait_fqcn.as_ref()),
                    file: loc.file.clone(),
                    line: loc.line,
                    col_start: loc.col_start,
                    col_end: loc.col_end,
                });
            }

            if !trait_class.is_trait() {
                let (article, kind) = if trait_class.is_interface() {
                    ("an", "interface")
                } else if trait_class.is_enum() {
                    ("an", "enum")
                } else {
                    ("a", "class")
                };
                all_issues.push(mir_issues::Issue::new(
                    mir_issues::IssueKind::InvalidTraitUse {
                        trait_name: tr_short.to_string(),
                        reason: format!("{tr_short} is {article} {kind}, not a trait"),
                    },
                    make_loc(),
                ));
                continue;
            }

            if class.is_enum() {
                if let Some(props) = trait_class.own_properties() {
                    for (prop_name, prop_def) in props.iter() {
                        if !prop_def.is_static {
                            all_issues.push(mir_issues::Issue::new(
                                mir_issues::IssueKind::InvalidTraitUse {
                                    trait_name: tr_short.to_string(),
                                    reason: format!(
                                        "Enum {fqcn} cannot use trait {tr_short}: it declares \
                                         a non-static property ${prop_name}, and enums cannot \
                                         carry state beyond their cases"
                                    ),
                                },
                                make_loc(),
                            ));
                        }
                    }
                }
            }

            // A `readonly class` requires EVERY property it carries — including
            // ones pulled in from a used trait — to be readonly. A trait property
            // declared without `readonly` (and not just an advisory `@readonly`
            // docblock tag) is a hard PHP fatal once consumed by a readonly class.
            if class.is_readonly() {
                if let Some(props) = trait_class.own_properties() {
                    for (prop_name, prop_def) in props.iter() {
                        if !prop_def.is_static
                            && !prop_def.from_docblock
                            && !prop_def.has_native_readonly
                        {
                            all_issues.push(mir_issues::Issue::new(
                                mir_issues::IssueKind::InvalidTraitUse {
                                    trait_name: tr_short.to_string(),
                                    reason: format!(
                                        "Readonly class {fqcn} cannot use trait {tr_short}: it \
                                         declares a non-readonly property ${prop_name}"
                                    ),
                                },
                                make_loc(),
                            ));
                        }
                    }
                }
            }

            // `@psalm-require-extends`/`@psalm-require-implements` constrain
            // whatever CLASS eventually consumes this trait chain — a trait
            // that merely re-composes another constrained trait (`trait A {
            // use B; }`) isn't itself required to satisfy it, since traits
            // can't extend/implement anything; the check re-applies once a
            // real class further up the chain uses A.
            if class.is_trait() {
                continue;
            }
            let (req_ext, req_impl): (Vec<Arc<str>>, Vec<Arc<str>>) = match &trait_class {
                crate::db::ClassLike::Trait(t) => {
                    (t.require_extends.to_vec(), t.require_implements.to_vec())
                }
                _ => (vec![], vec![]),
            };
            if req_ext.is_empty() && req_impl.is_empty() {
                continue;
            }

            for req in req_ext.iter() {
                let satisfies = fqcn == req.as_ref()
                    || class_all_parents
                        .iter()
                        .skip(1)
                        .any(|p| p.as_ref() == req.as_ref());
                if !satisfies {
                    all_issues.push(mir_issues::Issue::new(
                        mir_issues::IssueKind::InvalidTraitUse {
                            trait_name: tr_short.to_string(),
                            reason: format!(
                                "Class {fqcn} uses trait {tr_short} but does not extend {req}"
                            ),
                        },
                        make_loc(),
                    ));
                }
            }

            for req in req_impl.iter() {
                let satisfies = class_all_parents
                    .iter()
                    .skip(1)
                    .any(|p| p.as_ref() == req.as_ref());
                if !satisfies {
                    all_issues.push(mir_issues::Issue::new(
                        mir_issues::IssueKind::InvalidTraitUse {
                            trait_name: tr_short.to_string(),
                            reason: format!(
                                "Class {fqcn} uses trait {tr_short} but does not implement {req}"
                            ),
                        },
                        make_loc(),
                    ));
                }
            }
        }

        // `@psalm-require-extends`/`@psalm-require-implements` on a trait reached
        // only transitively (`class C { use A; }` where `A` itself `use`s the
        // constrained trait) was never validated at `C` — the loop above only
        // walks `trait_list`, i.e. `C`'s own direct `use` clauses. Reuse the
        // transitive `class_ancestors_by_fqcn` list fetched at the top of this
        // function (also used for the require-extends/implements checks above)
        // to find those and re-run just the require-extends/implements
        // satisfaction check for them; existence/kind/enum-readonly checks
        // stay direct-only since those are the direct user's responsibility,
        // not something a transitive re-export inherits.
        if !class.is_trait() {
            let direct: std::collections::HashSet<&str> =
                trait_list.iter().map(|t| t.as_ref()).collect();
            for ancestor in class_all_parents.iter() {
                if ancestor.as_ref() == fqcn || direct.contains(ancestor.as_ref()) {
                    continue;
                }
                let ancestor_here = crate::db::Fqcn::from_str(self.db, ancestor.as_ref());
                let Some(crate::db::ClassLike::Trait(t)) =
                    crate::db::find_class_like(self.db, ancestor_here)
                else {
                    continue;
                };
                if t.require_extends.is_empty() && t.require_implements.is_empty() {
                    continue;
                }
                let tr_short: Arc<str> = ancestor
                    .rsplit('\\')
                    .next()
                    .map(Arc::from)
                    .unwrap_or_else(|| ancestor.clone());
                let loc = class
                    .location()
                    .cloned()
                    .unwrap_or_else(|| mir_types::Location {
                        file: file.clone(),
                        line: 1,
                        line_end: 1,
                        col_start: 0,
                        col_end: 0,
                    });
                for req in t.require_extends.iter() {
                    let satisfies = fqcn == req.as_ref()
                        || class_all_parents.iter().any(|p| p.as_ref() == req.as_ref());
                    if !satisfies {
                        all_issues.push(mir_issues::Issue::new(
                            mir_issues::IssueKind::InvalidTraitUse {
                                trait_name: tr_short.to_string(),
                                reason: format!(
                                    "Class {fqcn} uses trait {tr_short} but does not extend {req}"
                                ),
                            },
                            loc.clone(),
                        ));
                    }
                }
                for req in t.require_implements.iter() {
                    let satisfies = class_all_parents.iter().any(|p| p.as_ref() == req.as_ref());
                    if !satisfies {
                        all_issues.push(mir_issues::Issue::new(
                            mir_issues::IssueKind::InvalidTraitUse {
                                trait_name: tr_short.to_string(),
                                reason: format!(
                                    "Class {fqcn} uses trait {tr_short} but does not implement {req}"
                                ),
                            },
                            loc.clone(),
                        ));
                    }
                }
            }
        }

        // `use T { T::missing as alias; }` (or an unqualified `as` naming no
        // method any used trait declares) — PHP fatals at class-declaration
        // time.
        if let crate::db::ClassLike::Class(c) = &class {
            let fallback_loc = mir_issues::Location {
                file: file.clone(),
                line: 1,
                line_end: 1,
                col_start: 0,
                col_end: 0,
            };
            for (alias_lower, (trait_name_opt, orig_lower, _vis_override, _alias_cased)) in
                c.trait_aliases.iter()
            {
                // A missing, non-trait or unused named trait is reported by
                // `check_trait_adaptations`.
                if let Some(t) = trait_name_opt {
                    let here = crate::db::Fqcn::from_str(self.db, t.as_ref());
                    if !crate::db::find_class_like(self.db, here).is_some_and(|c| c.is_trait())
                        || !trait_list.iter().any(|u| u.eq_ignore_ascii_case(t))
                    {
                        continue;
                    }
                }
                let candidates: &[Arc<str>] = match trait_name_opt {
                    Some(t) => std::slice::from_ref(t),
                    None => &trait_list,
                };
                // A trait also exposes the methods of the traits it uses.
                let mut pending: Vec<Arc<str>> = candidates.to_vec();
                let mut seen: rustc_hash::FxHashSet<String> = Default::default();
                let mut found = false;
                while let Some(t) = pending.pop() {
                    if !seen.insert(t.to_ascii_lowercase()) {
                        continue;
                    }
                    let here = crate::db::Fqcn::from_str(self.db, t.as_ref());
                    let Some(cl) = crate::db::find_class_like(self.db, here) else {
                        continue;
                    };
                    if cl.own_methods().contains_key(orig_lower.as_ref()) {
                        found = true;
                        break;
                    }
                    if let crate::db::ClassLike::Trait(td) = &cl {
                        pending.extend(td.traits.iter().cloned());
                    }
                }
                if !found {
                    all_issues.push(mir_issues::Issue::new(
                        mir_issues::IssueKind::UndefinedTraitAliasMethod {
                            trait_name: trait_name_opt
                                .as_ref()
                                .map(|t| t.rsplit('\\').next().unwrap_or(t.as_ref()).to_string()),
                            method: orig_lower.to_string(),
                        },
                        c.trait_alias_locations
                            .get(alias_lower)
                            .cloned()
                            .unwrap_or_else(|| fallback_loc.clone()),
                    ));
                }
            }
        }
    }
}

/// Location of the first docblock tag line (`@tag ...`, minus any trailing
/// `*/`) inside `doc_span` that mentions `fqcn`'s short name as a whole word.
fn docblock_tag_naming(
    file: &Arc<str>,
    source: &str,
    source_map: &php_rs_parser::source_map::SourceMap,
    doc_span: php_ast::Span,
    fqcn: &str,
) -> Option<mir_issues::Location> {
    let short = fqcn.rsplit('\\').next().unwrap_or(fqcn);
    let doc = source.get(doc_span.start as usize..doc_span.end as usize)?;
    let mut line_start = 0usize;
    for line in doc.split_inclusive('\n') {
        let base = line_start;
        line_start += line.len();
        let Some(at) = line.find('@') else { continue };
        let head = line[at..].trim_end().trim_end_matches("*/").trim_end();
        if !mentions_word(head, short) {
            continue;
        }
        let start = doc_span.start as usize + base + at;
        let end = start + head.len();
        let (l, c) = crate::diagnostics::offset_to_line_col(source, start as u32, source_map);
        let (l_end, c_end) = crate::diagnostics::offset_to_line_col(source, end as u32, source_map);
        return Some(mir_issues::Location {
            file: file.clone(),
            line: l,
            line_end: l_end,
            col_start: c,
            col_end: c_end,
        });
    }
    None
}

fn mentions_word(text: &str, word: &str) -> bool {
    let is_ident = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(word).any(|(i, _)| {
        !text[..i].chars().next_back().is_some_and(is_ident)
            && !text[i + word.len()..].chars().next().is_some_and(is_ident)
    })
}
