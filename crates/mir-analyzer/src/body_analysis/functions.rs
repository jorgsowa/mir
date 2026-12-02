use super::*;
use crate::util::reconcile_docblock_builtin_shadow;

impl<'a> BodyAnalyzer<'a> {
    #[allow(
        clippy::needless_option_as_deref,
        clippy::option_as_ref_deref,
        clippy::too_many_arguments
    )]
    pub(crate) fn analyze_fn_decl(
        &self,
        decl: &php_ast::owned::FunctionDecl,
        file: &Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
        all_issues: &mut Vec<Issue>,
        mut all_symbols: Option<&mut Vec<ResolvedSymbol>>,
    ) {
        {
            let mut resolved_navigation_facts = self.resolved_navigation_facts.borrow_mut();
            crate::attributes::check_function_attributes(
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
        if self.collect_navigation_facts {
            if let Some((fqn, _)) =
                lookup_function_node_for_decl(self.db, file.as_ref(), decl, source, source_map)
            {
                self.push_decl_name_fact(&decl.name, crate::Name::function(fqn));
            }
        }
        self.run_after_function_like_plugins(
            &super::plugin_hooks::FunctionLikeSite {
                name: decl.name.as_str().unwrap_or(""),
                class: None,
                params: &decl.params,
                declared: &|| {
                    lookup_function_node_for_decl(self.db, file.as_ref(), decl, source, source_map)
                        .as_ref()
                        .map(|(_, f)| f.params.clone())
                },
                span: decl.body.span,
            },
            file,
            source,
            source_map,
            all_issues,
        );
        for param in decl.params.iter() {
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
            // Defaults are fully analyzed below (the expression analyzer
            // emits UndefinedClass itself and records references).
        }
        if let Some(hint) = &decl.return_type {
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
        use crate::flow_state::FlowState;
        use crate::stmt::StatementsAnalyzer;
        let resolved =
            lookup_function_node_for_decl(self.db, file.as_ref(), decl, source, source_map);
        let fqn = resolved.as_ref().map(|(f, _)| f.clone());
        #[allow(clippy::type_complexity)]
        let (params, return_ty, template_params, declared_throws): (
            Arc<[mir_codebase::DeclaredParam]>,
            _,
            Vec<_>,
            Arc<[Arc<str>]>,
        ) = match &resolved {
            Some((_, storage)) => {
                if crate::util::declared_params_match(&storage.params, &decl.params) {
                    (
                        Arc::clone(&storage.params),
                        storage.return_type.as_deref().cloned(),
                        storage.template_params.clone(),
                        Arc::from(storage.throws.as_slice()),
                    )
                } else {
                    (
                        Arc::from(ast_derived_fn_params(&decl.params)),
                        None,
                        vec![],
                        Arc::from([]),
                    )
                }
            }
            None => (
                Arc::from(ast_derived_fn_params(&decl.params)),
                None,
                vec![],
                Arc::from([]),
            ),
        };
        // A docblock-shadowed builtin param/return type (P28) must not carry
        // its lenient bare name into this body's own flow tracking — see
        // `reconcile_declared_params_for_body`'s doc comment.
        let params =
            crate::util::reconcile_declared_params_for_body(self.db, file.as_ref(), params);
        let return_ty =
            return_ty.map(|t| reconcile_docblock_builtin_shadow(self.db, file.as_ref(), t));

        if self.mode == AnalysisMode::Full {
            self.emit_missing_fn_types(
                decl,
                resolved.as_ref().map(|(_, s)| s),
                file,
                source,
                source_map,
                all_issues,
            );
        }

        self.check_and_record_throws_classes(
            &declared_throws,
            decl.name.span,
            file,
            source,
            source_map,
            all_issues,
        );

        // A docblock @return that conflicts with the native hint must not
        // make the function's own valid `return` statements look invalid —
        // the native hint is runtime truth. This only affects body-statement
        // checking below; the MismatchingDocblockReturnType check further
        // down in this function still compares against the raw, unfiltered
        // docblock value (via `stored`, independent of `return_ty`).
        let return_ty = super::return_ty_for_body_check(
            self.db,
            file.as_ref(),
            return_ty,
            decl.return_type.as_ref(),
            None,
        );
        let declared_return = return_ty.clone();
        let mut ctx = FlowState::for_method_with_templates(
            &crate::subtype::canonical_params(self.db, &params),
            return_ty,
            declared_throws,
            None,
            None,
            None,
            crate::body_analysis::is_strict_types_file(source),
            false,
            true,
            Some(&template_params),
        );
        ctx.is_in_pure_fn = resolved.as_ref().map(|(_, s)| s.is_pure).unwrap_or(false);
        // A free function has no `$this`, so `@mutation-free` has nothing to
        // exempt — its only meaningful half is exactly `@external-mutation-
        // free`'s "don't mutate a parameter" constraint. Reuse the existing
        // (method-shaped) flag rather than introduce a function-specific one:
        // its own gate (`recv_stripped != "this" && recv is a param`) already
        // does the right thing here, since a free function's receiver is
        // never literally `"this"`. `@pure` already covers this case via its
        // own, separate `is_in_pure_fn` check above.
        ctx.is_in_external_mutation_free_method = resolved
            .as_ref()
            .is_some_and(|(_, s)| s.is_mutation_free || s.is_external_mutation_free);
        ctx.current_function_fqn = fqn.clone();
        ctx.fn_throws_void = resolved.as_ref().is_some_and(|(_, s)| s.throws_void);
        seed_param_locations(&mut ctx, &decl.params, source, source_map);
        keep_native_class_hints(&mut ctx, &decl.params, self.db, file);
        crate::taint::seed_param_labels(&mut ctx, &params, &decl.body.stmts, self.summarize_taint);
        crate::taint::seed_object_guards(&mut ctx, &params, &[], &decl.body.stmts, self.db, file);
        if self.db.taint_analysis() && !self.summarize_taint {
            if let Some(fqn) = &fqn {
                crate::frameworks::wordpress::seed_handler_args(
                    &mut ctx,
                    self.db,
                    file.as_ref(),
                    &crate::frameworks::wordpress::function_handler(fqn),
                );
            }
        }
        if self.db.taint_analysis() && self.db.public_api_taint() && !self.summarize_taint {
            for name in crate::taint::public_api_params(&decl.params) {
                ctx.taint_var(name, crate::taint::Taint::ALL);
            }
        }
        record_param_symbols(
            all_symbols.as_deref_mut(),
            file,
            &decl.params,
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
        sa.record_reference_locations = self.record_reference_locations;
        sa.collect_navigation_facts = self.collect_navigation_facts;
        sa.collect_resolved_navigation_facts = self.collect_resolved_navigation_facts;
        // Parameter defaults are constant expressions outside the body flow;
        // analyze them (mirroring the class-method path) so `Cfg::MODE`-style
        // defaults record references.
        if self.mode == AnalysisMode::Full {
            let mut default_ctx = FlowState::new();
            default_ctx.strict_types = ctx.strict_types;
            for p in decl.params.iter() {
                if let Some(default) = &p.default {
                    let mut ea = sa.expr_analyzer(&default_ctx);
                    let _ = ea.analyze(default, &mut default_ctx);
                    sa.check_param_default_range(fqn.as_deref().unwrap_or_default(), p, &params);
                }
            }
        }
        ctx.is_generator = body_has_yield(&decl.body.stmts);
        sa.analyze_stmts(&decl.body.stmts, &mut ctx);
        let inferred = merge_return_types(&sa.return_types, ctx.diverges);
        let inferred = if sa.yielded_types.is_empty() {
            inferred
        } else {
            build_generator_return_type(&sa.yielded_types, inferred)
        };
        let body_diverges = ctx.diverges;
        let taint_summary = crate::taint::finish_summary(&mut sa.taint_summary, &ctx, sa.source);
        drop(sa);

        if self.mode == AnalysisMode::Full {
            emit_unused_params(&params, &ctx, "", file, all_issues, 0);
            emit_unused_variables(&ctx, file, all_issues);
            all_issues.extend(buf.into_all_issues());
        }

        if self.mode == AnalysisMode::Full && !ctx.is_generator {
            crate::diagnostics::check_missing_return(
                declared_return.as_ref(),
                body_diverges,
                decl.return_type
                    .as_ref()
                    .map_or(&decl.body.span, |hint| &hint.span),
                file,
                source,
                source_map,
                all_issues,
            );
        }

        if let Some(fqn) = fqn {
            self.record_function_inference(&fqn, &inferred);
            self.record_function_taint(&fqn, taint_summary);
        }
    }

    /// Missing type declarations (Psalm parity): a top-level function with
    /// neither a native hint nor a docblock type. `stored` carries the
    /// docblock-resolved types, so absent there + absent in the AST = missing.
    fn emit_missing_fn_types(
        &self,
        decl: &php_ast::owned::FunctionDecl,
        stored: Option<&Arc<mir_codebase::definitions::FunctionDef>>,
        file: &Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
        issues: &mut Vec<Issue>,
    ) {
        let fn_name = decl.name.as_str().unwrap_or("");
        let stored_params_match =
            stored.is_some_and(|s| crate::util::declared_params_match(&s.params, &decl.params));
        if decl.return_type.is_none()
            && stored.is_none_or(|s| s.return_type.is_none())
            && !fn_name.is_empty()
        {
            let span = decl.name.span;
            let (line, col_start) =
                crate::diagnostics::offset_to_line_col(source, span.start, source_map);
            let (line_end, col_end) =
                crate::diagnostics::offset_to_line_col(source, span.end, source_map);
            issues.push(mir_issues::Issue::new(
                mir_issues::IssueKind::MissingReturnType {
                    fn_name: fn_name.to_string(),
                },
                mir_issues::Location {
                    file: file.clone(),
                    line,
                    line_end,
                    col_start,
                    col_end: crate::diagnostics::clamp_col_end(line, line_end, col_start, col_end),
                },
            ));
        }
        for (i, ast_param) in decl.params.iter().enumerate() {
            let stored_ty_present = stored_params_match
                && stored.is_some_and(|s| s.params.get(i).is_some_and(|p| p.ty.is_some()));
            if ast_param.type_hint.is_none() && !stored_ty_present {
                let param_name = ast_param
                    .name
                    .as_str()
                    .unwrap_or("")
                    .trim_start_matches('$')
                    .to_string();
                let span = ast_param.name.span;
                let (line, col_start) =
                    crate::diagnostics::offset_to_line_col(source, span.start, source_map);
                let (line_end, col_end) =
                    crate::diagnostics::offset_to_line_col(source, span.end, source_map);
                issues.push(mir_issues::Issue::new(
                    mir_issues::IssueKind::MissingParamType {
                        fn_name: fn_name.to_string(),
                        param: param_name,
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

        // Docblock signature mismatches (Psalm parity): a docblock type that
        // contradicts the native hint. The stored type is the docblock-resolved
        // one (collector prefers docblock and marks `from_docblock`); the hint
        // is converted and namespace-resolved here for the comparison.
        let Some(stored) = stored else { return };
        let template_names: Vec<&str> = stored
            .template_params
            .iter()
            .map(|tp| tp.name.as_ref())
            .collect();
        // A `@return` that contradicts the hint is stored as the hint, so read it from the docblock.
        let contradicting_doc_return = stored
            .return_type
            .as_deref()
            .is_some_and(|t| !t.from_docblock)
            .then(|| {
                decl.doc_comment
                    .as_ref()
                    .and_then(|c| crate::parser::DocblockParser::parse(&c.text).return_type)
            })
            .flatten()
            .map(|t| {
                let mut t =
                    crate::expr::helpers::resolve_named_objects_in_union(t, self.db, file.as_ref());
                t.from_docblock = true;
                t
            });
        if let (Some(hint), Some(doc_ty)) = (
            &decl.return_type,
            contradicting_doc_return
                .as_ref()
                .or(stored.return_type.as_deref()),
        ) {
            if doc_ty.from_docblock
                && !docblock_type_unresolvable(doc_ty, &template_names)
                && !fn_name.is_empty()
            {
                let hint_ty = crate::expr::helpers::resolve_named_objects_in_union_native(
                    crate::parser::type_from_hint_owned(hint, None),
                    self.db,
                    file.as_ref(),
                );
                let doc_ty =
                    &reconcile_docblock_builtin_shadow(self.db, file.as_ref(), doc_ty.clone());
                if !hint_ty.is_mixed()
                    && !doc_ty.is_mixed()
                    && docblock_conflicts_with_hint(self.db, doc_ty, &hint_ty)
                {
                    let span = decl.name.span;
                    let (line, col_start) =
                        crate::diagnostics::offset_to_line_col(source, span.start, source_map);
                    let (line_end, col_end) =
                        crate::diagnostics::offset_to_line_col(source, span.end, source_map);
                    issues.push(mir_issues::Issue::new(
                        mir_issues::IssueKind::MismatchingDocblockReturnType {
                            declared: doc_ty.to_string(),
                            inferred: hint_ty.to_string(),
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
        // UndefinedDocblockClass: docblock @return type references a non-existent class.
        if let Some(doc_ty) = stored.return_type.as_deref().filter(|t| t.from_docblock) {
            let span = decl.name.span;
            let (line, col_start) =
                crate::diagnostics::offset_to_line_col(source, span.start, source_map);
            let (line_end, col_end) =
                crate::diagnostics::offset_to_line_col(source, span.end, source_map);
            // Recurse into type-argument lists, array/list element+key types, and
            // intersections — not just the top-level atomic — so `Foo[]`,
            // `array<int, Foo>`, `list<Foo>`, and `Foo&Bar` all get their
            // member classes existence-checked and reference-recorded too.
            let mut fqcns = Vec::new();
            super::classes::collect_named_object_fqcns_with_arity(doc_ty, &mut fqcns);
            for (fqcn, arity) in &fqcns {
                if template_names.iter().any(|t| *t == fqcn.as_ref())
                    || is_enum_case_ref(self.db, fqcn)
                {
                    continue;
                }
                if !crate::db::class_exists(self.db, fqcn.as_ref()) {
                    issues.push(mir_issues::Issue::new(
                        mir_issues::IssueKind::UndefinedDocblockClass {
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
                    if self.mode == AnalysisMode::Full && self.record_reference_locations {
                        self.db.record_reference_location(crate::db::RefLoc {
                            symbol_key: self.class_ref_key(fqcn.as_ref()),
                            file: file.clone(),
                            line,
                            col_start,
                            col_end: crate::diagnostics::clamp_col_end(
                                line, line_end, col_start, col_end,
                            ),
                        });
                    }
                    if let Some(message) =
                        super::classes::check_generic_arity(self.db, fqcn, *arity)
                    {
                        issues.push(mir_issues::Issue::new(
                            mir_issues::IssueKind::InvalidDocblock { message },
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
        // Param docblock types are not flagged `from_docblock` in storage, so
        // re-parse the doc comment to know which params have a docblock type.
        let doc = decl
            .doc_comment
            .as_ref()
            .map(|c| crate::parser::DocblockParser::parse(&c.text))
            .unwrap_or_default();
        {
            for ast_param in decl.params.iter() {
                let raw_name = ast_param.name.as_str().unwrap_or_default();
                let (Some(hint), Some(doc_raw)) =
                    (&ast_param.type_hint, doc.get_param_type(raw_name))
                else {
                    continue;
                };
                let doc_ty = crate::expr::helpers::resolve_named_objects_in_union(
                    doc_raw.clone(),
                    self.db,
                    file.as_ref(),
                );
                if docblock_type_unresolvable(&doc_ty, &template_names) {
                    continue;
                }
                let doc_ty = reconcile_docblock_builtin_shadow(self.db, file.as_ref(), doc_ty);
                let hint_ty = crate::expr::helpers::resolve_named_objects_in_union_native(
                    crate::parser::type_from_hint_owned(hint, None),
                    self.db,
                    file.as_ref(),
                );
                if hint_ty.is_mixed()
                    || doc_ty.is_mixed()
                    || !docblock_conflicts_with_hint(self.db, &doc_ty, &hint_ty)
                {
                    continue;
                }
                let param_name = ast_param
                    .name
                    .as_str()
                    .unwrap_or("")
                    .trim_start_matches('$')
                    .to_string();
                let span = ast_param.name.span;
                let (line, col_start) =
                    crate::diagnostics::offset_to_line_col(source, span.start, source_map);
                let (line_end, col_end) =
                    crate::diagnostics::offset_to_line_col(source, span.end, source_map);
                issues.push(mir_issues::Issue::new(
                    mir_issues::IssueKind::MismatchingDocblockParamType {
                        param: param_name,
                        declared: doc_ty.to_string(),
                        inferred: hint_ty.to_string(),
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
        // UndefinedDocblockClass: @param docblock references a non-existent class.
        // Runs separately from the MismatchingDocblockParamType loop because that
        // loop requires both a native hint and a docblock type, while this check
        // only needs a docblock type.
        {
            let fn_span = decl.name.span;
            let (fn_line, fn_col_start) =
                crate::diagnostics::offset_to_line_col(source, fn_span.start, source_map);
            let (fn_line_end, fn_col_end) =
                crate::diagnostics::offset_to_line_col(source, fn_span.end, source_map);
            // Type alias names defined on this function (@psalm-type / @psalm-import-type).
            // These are not class names and must not be flagged as UndefinedDocblockClass.
            let type_alias_names: rustc_hash::FxHashSet<&str> = doc
                .type_aliases
                .iter()
                .map(|a| a.name.as_str())
                .chain(doc.import_types.iter().map(|i| i.local.as_str()))
                .collect();
            for ast_param in decl.params.iter() {
                let raw_name = ast_param.name.as_str().unwrap_or_default();
                let Some(doc_raw) = doc.get_param_type(raw_name) else {
                    continue;
                };
                let doc_ty = crate::expr::helpers::resolve_named_objects_in_union(
                    doc_raw.clone(),
                    self.db,
                    file.as_ref(),
                );
                // Recurse into type-argument lists, array/list element+key types,
                // and intersections — not just the top-level atomic — so
                // `Foo[]`, `array<int, Foo>`, `list<Foo>`, and `Foo&Bar` all get
                // their member classes existence-checked and reference-recorded.
                let mut fqcns = Vec::new();
                super::classes::collect_named_object_fqcns_with_arity(&doc_ty, &mut fqcns);
                for (fqcn, arity) in &fqcns {
                    // Skip pseudo-types (non-falsy-string), callables (pure-callable(…)),
                    // class-constants (Ns\C::A), float-literals (0.3), and namespace-resolved
                    // template params (App\T where T is a declared template).
                    let looks_like_class = !fqcn.contains('-')
                        && !fqcn.contains('(')
                        && !fqcn.contains("::")
                        && !fqcn.contains('.')
                        && !fqcn.starts_with(|c: char| c.is_ascii_digit());
                    let last_segment = fqcn.rsplit('\\').next().unwrap_or(fqcn.as_ref());
                    let is_template = template_names
                        .iter()
                        .any(|t| *t == fqcn.as_ref() || *t == last_segment);
                    let is_alias = type_alias_names.contains(last_segment)
                        || type_alias_names.contains(fqcn.as_ref());
                    if !looks_like_class || is_template || is_alias {
                        continue;
                    }
                    if !crate::db::class_exists(self.db, fqcn.as_ref()) {
                        issues.push(mir_issues::Issue::new(
                            mir_issues::IssueKind::UndefinedDocblockClass {
                                name: fqcn.to_string(),
                            },
                            mir_issues::Location {
                                file: file.clone(),
                                line: fn_line,
                                line_end: fn_line_end,
                                col_start: fn_col_start,
                                col_end: crate::diagnostics::clamp_col_end(
                                    fn_line,
                                    fn_line_end,
                                    fn_col_start,
                                    fn_col_end,
                                ),
                            },
                        ));
                        continue;
                    }
                    if self.mode == AnalysisMode::Full && self.record_reference_locations {
                        self.db.record_reference_location(crate::db::RefLoc {
                            symbol_key: self.class_ref_key(fqcn.as_ref()),
                            file: file.clone(),
                            line: fn_line,
                            col_start: fn_col_start,
                            col_end: crate::diagnostics::clamp_col_end(
                                fn_line,
                                fn_line_end,
                                fn_col_start,
                                fn_col_end,
                            ),
                        });
                    }
                    if let Some(message) =
                        super::classes::check_generic_arity(self.db, fqcn, *arity)
                    {
                        issues.push(mir_issues::Issue::new(
                            mir_issues::IssueKind::InvalidDocblock { message },
                            mir_issues::Location {
                                file: file.clone(),
                                line: fn_line,
                                line_end: fn_line_end,
                                col_start: fn_col_start,
                                col_end: crate::diagnostics::clamp_col_end(
                                    fn_line,
                                    fn_line_end,
                                    fn_col_start,
                                    fn_col_end,
                                ),
                            },
                        ));
                    }
                }
            }
        }
    }

    /// Pure entry point: run the same analysis as [`Self::analyze_fn_decl`] for
    /// one function decl, but return the result instead of mutating
    /// caller-owned buffers. Used by the `infer_function` salsa tracked query.
    ///
    /// `ResolvedSymbol`s observed during the walk are intentionally dropped —
    /// symbols are re-walked on demand to keep the cache small.
    ///
    /// Ref-loc isolation: the walk is bracketed by a push/pop of a staging
    /// frame, so only refs produced by *this* call are returned — refs
    /// already staged on the handle (or recorded by a nested tracked query)
    /// are unaffected.
    pub(crate) fn analyze_fn_decl_pure(
        &self,
        decl: &php_ast::owned::FunctionDecl,
        file: &Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
    ) -> crate::db::FunctionInferenceResult {
        use crate::flow_state::FlowState;
        use crate::stmt::StatementsAnalyzer;
        // Isolate this walk's refs in a fresh staging frame; popped at exit.
        self.db.push_ref_loc_frame();

        let mut issues: Vec<Issue> = Vec::new();

        for param in decl.params.iter() {
            if let Some(hint) = &param.type_hint {
                self.check_and_record_type_hint_classes(
                    hint,
                    file,
                    source,
                    source_map,
                    &mut issues,
                    None,
                );
            }
            if let Some(default_expr) = &param.default {
                check_expr_for_undefined_classes(
                    default_expr,
                    self.db,
                    file,
                    source,
                    source_map,
                    &mut issues,
                    self.php_version,
                );
            }
        }
        if let Some(hint) = &decl.return_type {
            self.check_and_record_type_hint_classes(
                hint,
                file,
                source,
                source_map,
                &mut issues,
                None,
            );
        }

        let resolved =
            lookup_function_node_for_decl(self.db, file.as_ref(), decl, source, source_map);
        if self.mode == AnalysisMode::Full {
            self.emit_missing_fn_types(
                decl,
                resolved.as_ref().map(|(_, s)| s),
                file,
                source,
                source_map,
                &mut issues,
            );
        }
        #[allow(clippy::type_complexity)]
        let (params, return_ty, template_params, declared_throws): (
            Arc<[mir_codebase::DeclaredParam]>,
            _,
            Vec<_>,
            Arc<[Arc<str>]>,
        ) = match &resolved {
            Some((_, storage))
                if crate::util::declared_params_match(&storage.params, &decl.params) =>
            {
                (
                    Arc::clone(&storage.params),
                    storage.return_type.as_deref().cloned(),
                    storage.template_params.clone(),
                    Arc::from(storage.throws.as_slice()),
                )
            }
            _ => (
                Arc::from(ast_derived_fn_params(&decl.params)),
                None,
                vec![],
                Arc::from([]),
            ),
        };
        // See the P28 comment on the analogous block in `analyze_fn_decl`.
        let params =
            crate::util::reconcile_declared_params_for_body(self.db, file.as_ref(), params);
        let return_ty =
            return_ty.map(|t| reconcile_docblock_builtin_shadow(self.db, file.as_ref(), t));

        self.check_and_record_throws_classes(
            &declared_throws,
            decl.name.span,
            file,
            source,
            source_map,
            &mut issues,
        );

        let mut ctx = FlowState::for_method_with_templates(
            &crate::subtype::canonical_params(self.db, &params),
            return_ty,
            declared_throws,
            None,
            None,
            None,
            crate::body_analysis::is_strict_types_file(source),
            false,
            true,
            Some(&template_params),
        );
        ctx.fn_throws_void = resolved.as_ref().is_some_and(|(_, s)| s.throws_void);
        seed_param_locations(&mut ctx, &decl.params, source, source_map);

        let mut buf = self.issue_buffer();
        let mut sa = StatementsAnalyzer::new(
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
        sa.collect_symbols = self.collect_symbols;
        sa.capture_symbol_types = self.capture_symbol_types;
        sa.collect_navigation_facts = self.collect_navigation_facts;
        sa.collect_resolved_navigation_facts = self.collect_resolved_navigation_facts;
        // The symbol buffer above is dropped at return — skip building it.
        sa.collect_symbols = false;
        ctx.is_generator = body_has_yield(&decl.body.stmts);
        sa.analyze_stmts(&decl.body.stmts, &mut ctx);
        let inferred = merge_return_types(&sa.return_types, ctx.diverges);
        let inferred = if sa.yielded_types.is_empty() {
            inferred
        } else {
            build_generator_return_type(&sa.yielded_types, inferred)
        };
        drop(sa);

        if self.mode == AnalysisMode::Full {
            emit_unused_params(&params, &ctx, "", file, &mut issues, 0);
            emit_unused_variables(&ctx, file, &mut issues);
            issues.extend(buf.into_all_issues());
        }

        let ref_locs = self.db.pop_ref_loc_frame();

        crate::db::FunctionInferenceResult {
            issues,
            ref_locs,
            return_type: Some(inferred),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn analyze_fn_decl_typed(
        &self,
        decl: &php_ast::owned::FunctionDecl,
        file: &Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
        all_issues: &mut Vec<Issue>,
        type_envs: &mut FxHashMap<crate::type_env::ScopeId, crate::type_env::TypeEnv>,
        all_symbols: &mut Vec<ResolvedSymbol>,
    ) {
        use crate::flow_state::FlowState;
        use crate::stmt::StatementsAnalyzer;
        {
            let mut resolved_navigation_facts = self.resolved_navigation_facts.borrow_mut();
            crate::attributes::check_function_attributes(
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
        let fn_name = decl.name.as_str().unwrap_or("").to_string();

        self.run_after_function_like_plugins(
            &super::plugin_hooks::FunctionLikeSite {
                name: decl.name.as_str().unwrap_or(""),
                class: None,
                params: &decl.params,
                declared: &|| {
                    lookup_function_node_for_decl(self.db, file.as_ref(), decl, source, source_map)
                        .as_ref()
                        .map(|(_, f)| f.params.clone())
                },
                span: decl.body.span,
            },
            file,
            source,
            source_map,
            all_issues,
        );

        for param in decl.params.iter() {
            if let Some(hint) = &param.type_hint {
                self.check_and_record_type_hint_classes(
                    hint,
                    file,
                    source,
                    source_map,
                    all_issues,
                    Some(&mut *all_symbols),
                );
            }
            if let Some(default_expr) = &param.default {
                check_expr_for_undefined_classes(
                    default_expr,
                    self.db,
                    file,
                    source,
                    source_map,
                    all_issues,
                    self.php_version,
                );
            }
        }
        if let Some(hint) = &decl.return_type {
            self.check_and_record_type_hint_classes(
                hint,
                file,
                source,
                source_map,
                all_issues,
                Some(&mut *all_symbols),
            );
        }

        let resolved =
            lookup_function_node_for_decl(self.db, file.as_ref(), decl, source, source_map);
        if self.mode == AnalysisMode::Full {
            self.emit_missing_fn_types(
                decl,
                resolved.as_ref().map(|(_, s)| s),
                file,
                source,
                source_map,
                all_issues,
            );
        }
        let fqn = resolved.as_ref().map(|(f, _)| f.clone());
        let (params, return_ty, declared_throws): (
            Arc<[mir_codebase::DeclaredParam]>,
            _,
            Arc<[Arc<str>]>,
        ) = match &resolved {
            Some((_, storage)) => {
                if crate::util::declared_params_match(&storage.params, &decl.params) {
                    (
                        Arc::clone(&storage.params),
                        storage.return_type.as_deref().cloned(),
                        Arc::from(storage.throws.as_slice()),
                    )
                } else {
                    (
                        Arc::from(ast_derived_fn_params(&decl.params)),
                        None,
                        Arc::from([]),
                    )
                }
            }
            None => (
                Arc::from(ast_derived_fn_params(&decl.params)),
                None,
                Arc::from([]),
            ),
        };
        // See the P28 comment on the analogous block in `analyze_fn_decl`.
        let params =
            crate::util::reconcile_declared_params_for_body(self.db, file.as_ref(), params);
        let return_ty =
            return_ty.map(|t| reconcile_docblock_builtin_shadow(self.db, file.as_ref(), t));

        self.check_and_record_throws_classes(
            &declared_throws,
            decl.name.span,
            file,
            source,
            source_map,
            all_issues,
        );

        let mut ctx = FlowState::for_function(
            &crate::subtype::canonical_params(self.db, &params),
            return_ty,
            declared_throws,
            None,
            None,
            None,
            crate::body_analysis::is_strict_types_file(source),
            true,
        );
        ctx.is_in_pure_fn = resolved.as_ref().map(|(_, s)| s.is_pure).unwrap_or(false);
        // A free function has no `$this`, so `@mutation-free` has nothing to
        // exempt — its only meaningful half is exactly `@external-mutation-
        // free`'s "don't mutate a parameter" constraint. Reuse the existing
        // (method-shaped) flag rather than introduce a function-specific one:
        // its own gate (`recv_stripped != "this" && recv is a param`) already
        // does the right thing here, since a free function's receiver is
        // never literally `"this"`. `@pure` already covers this case via its
        // own, separate `is_in_pure_fn` check above.
        ctx.is_in_external_mutation_free_method = resolved
            .as_ref()
            .is_some_and(|(_, s)| s.is_mutation_free || s.is_external_mutation_free);
        ctx.current_function_fqn = fqn.clone();
        ctx.fn_throws_void = resolved.as_ref().is_some_and(|(_, s)| s.throws_void);
        seed_param_locations(&mut ctx, &decl.params, source, source_map);
        crate::taint::seed_param_labels(&mut ctx, &params, &decl.body.stmts, self.summarize_taint);
        crate::taint::seed_object_guards(&mut ctx, &params, &[], &decl.body.stmts, self.db, file);
        if self.db.taint_analysis() && !self.summarize_taint {
            if let Some(fqn) = &fqn {
                crate::frameworks::wordpress::seed_handler_args(
                    &mut ctx,
                    self.db,
                    file.as_ref(),
                    &crate::frameworks::wordpress::function_handler(fqn),
                );
            }
        }
        if self.db.taint_analysis() && self.db.public_api_taint() && !self.summarize_taint {
            for name in crate::taint::public_api_params(&decl.params) {
                ctx.taint_var(name, crate::taint::Taint::ALL);
            }
        }
        record_param_symbols(
            Some(all_symbols),
            file,
            &decl.params,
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
            Some(all_symbols),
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
        ctx.is_generator = body_has_yield(&decl.body.stmts);
        sa.analyze_stmts(&decl.body.stmts, &mut ctx);
        let inferred = merge_return_types(&sa.return_types, ctx.diverges);
        let inferred = if sa.yielded_types.is_empty() {
            inferred
        } else {
            build_generator_return_type(&sa.yielded_types, inferred)
        };
        let taint_summary = crate::taint::finish_summary(&mut sa.taint_summary, &ctx, sa.source);
        drop(sa);

        let scope_name = fqn.clone().unwrap_or_else(|| Arc::from(fn_name));
        type_envs.insert(
            crate::type_env::ScopeId::Function {
                file: file.clone(),
                name: scope_name,
            },
            crate::type_env::TypeEnv::new(ctx.vars.clone()),
        );

        if self.mode == AnalysisMode::Full {
            emit_unused_params(&params, &ctx, "", file, all_issues, 0);
            emit_unused_variables(&ctx, file, all_issues);
            all_issues.extend(buf.into_all_issues());
        }

        if let Some(fqn) = fqn {
            self.record_function_inference(&fqn, &inferred);
            self.record_function_taint(&fqn, taint_summary);
        }
    }
}

/// Whether `name` is an `Enum::Case` docblock reference to an existing case.
fn is_enum_case_ref(db: &dyn crate::db::MirDatabase, name: &str) -> bool {
    let Some((enum_name, case)) = name.split_once("::") else {
        return false;
    };
    matches!(
        crate::db::find_class_like(db, crate::db::Fqcn::from_str(db, enum_name)),
        Some(crate::db::ClassLike::Enum(e)) if e.cases.contains_key(case)
    )
}
