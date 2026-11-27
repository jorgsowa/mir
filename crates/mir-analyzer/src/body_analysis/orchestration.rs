use super::*;
use crate::ast_ext::NameBareExt as _;

impl<'a> BodyAnalyzer<'a> {
    /// body analysis: walk all function/method bodies in one file, return issues, and
    /// write inferred return types back to the codebase.
    pub(crate) fn analyze_bodies(
        &self,
        program: &php_ast::owned::Program,
        file: Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
    ) -> (Vec<Issue>, Vec<ResolvedSymbol>) {
        let analyzed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::recursion::ensure_phase_stack(|| {
                self.analyze_bodies_inner(program, file.clone(), source, source_map)
            })
        }));
        analyzed.unwrap_or_else(|payload| (vec![analyzer_error(file, payload)], Vec::new()))
    }

    fn analyze_bodies_inner(
        &self,
        program: &php_ast::owned::Program,
        file: Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
    ) -> (Vec<Issue>, Vec<ResolvedSymbol>) {
        let mut all_issues = Vec::new();
        let mut all_symbols = Vec::new();

        if self.mode == AnalysisMode::Full {
            check_duplicate_declarations(
                &program.stmts,
                &file,
                source,
                source_map,
                &mut all_issues,
            );
            check_optional_before_required(
                &program.stmts,
                self.php_version,
                &file,
                source,
                source_map,
                &mut all_issues,
            );
            check_deprecated_syntax(&program.stmts, &file, source, source_map, &mut all_issues);
        }

        self.analyze_top_level_stmts(
            &program.stmts,
            &file,
            source,
            source_map,
            &mut all_issues,
            &mut all_symbols,
        );

        // Analyze top-level executable statements in global scope. The
        // inference-only sweep only primes function/method return types; top-
        // level diagnostics and references are produced by the main sweep.
        self.analyze_global_exec(
            program,
            &file,
            source,
            source_map,
            &mut all_issues,
            Some(&mut all_symbols),
        );

        crate::metrics::record_whole_file_body_walk(file.as_ref(), all_symbols.len());
        self.db.note_work(crate::db::Work::WholeFileWalk, 1);
        self.db
            .note_work(crate::db::Work::SymbolAllocated, all_symbols.len() as u64);
        (all_issues, all_symbols)
    }

    /// Analyze top-level executable statements in global scope (Full mode
    /// only). Extracted from [`Self::analyze_bodies`] so the per-scope
    /// tracked query can run it as its own scope.
    pub(crate) fn analyze_global_exec(
        &self,
        program: &php_ast::owned::Program,
        file: &Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
        all_issues: &mut Vec<Issue>,
        all_symbols: Option<&mut Vec<ResolvedSymbol>>,
    ) {
        if self.mode != AnalysisMode::Full
            && !self.collect_symbols
            && !self.collect_navigation_facts
            && !self.collect_resolved_navigation_facts
            && !self.collect_global_taint
        {
            return;
        }

        use crate::flow_state::FlowState;
        use crate::stmt::StatementsAnalyzer;
        let mut ctx = FlowState::new();
        let mut buf = self.issue_buffer();
        let mut sa = StatementsAnalyzer::new(
            self.db,
            file.clone(),
            source,
            source_map,
            &mut buf,
            all_symbols,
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
        // Braced namespace bodies carry ordinary executable statements
        // (`namespace Shop { $o = new Order(1); }`); walk them like top-level
        // code. Declarations stay skipped at every level — they're analyzed
        // by their own scopes.
        fn exec_stmts(
            sa: &mut crate::stmt::StatementsAnalyzer<'_>,
            ctx: &mut crate::flow_state::FlowState,
            stmts: &[php_ast::owned::Stmt],
            file: &Arc<str>,
        ) {
            use php_ast::owned::StmtKind;
            for stmt in stmts.iter() {
                let _scope = crate::db::ns_scope::enter(sa.db, file, stmt.span.start);
                match &stmt.kind {
                    StmtKind::Function(_)
                    | StmtKind::Class(_)
                    | StmtKind::Enum(_)
                    | StmtKind::Interface(_)
                    | StmtKind::Trait(_)
                    | StmtKind::Use(_) => {}
                    StmtKind::Namespace(ns) => {
                        if let php_ast::owned::NamespaceBody::Braced(body) = &ns.body {
                            exec_stmts(sa, ctx, &body.stmts, file);
                        }
                    }
                    // Process Declare so that `declare(strict_types=1)` updates
                    // ctx.strict_types before later executable stmts are analyzed.
                    _ => {
                        sa.analyze_stmt(stmt, ctx);
                    }
                }
            }
        }
        exec_stmts(&mut sa, &mut ctx, &program.stmts, file);
        drop(sa);
        if self.collect_global_taint {
            self.record_top_level_state(&ctx);
        }
        if self.mode == AnalysisMode::Full {
            // The file including this one reads what its top-level code leaves behind.
            let included = !ctx.last_write_locs.is_empty()
                && self
                    .db
                    .lookup_source_file(file)
                    .is_some_and(|sf| crate::db::taint_sources::is_included(self.db, sf));
            if !included {
                crate::diagnostics::emit_unused_variables(&ctx, file, all_issues);
            }
            all_issues.extend(buf.into_all_issues());
        }
    }

    /// Like `analyze_bodies` but also populates `type_envs` with per-scope type environments.
    pub(crate) fn analyze_bodies_typed(
        &self,
        program: &php_ast::owned::Program,
        file: Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
        type_envs: &mut FxHashMap<crate::type_env::ScopeId, crate::type_env::TypeEnv>,
        all_symbols: &mut Vec<ResolvedSymbol>,
    ) -> Vec<Issue> {
        let analyzed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::recursion::ensure_phase_stack(|| {
                self.analyze_bodies_typed_inner(
                    program,
                    file.clone(),
                    source,
                    source_map,
                    type_envs,
                    all_symbols,
                )
            })
        }));
        analyzed.unwrap_or_else(|payload| vec![analyzer_error(file, payload)])
    }

    fn analyze_bodies_typed_inner(
        &self,
        program: &php_ast::owned::Program,
        file: Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
        type_envs: &mut FxHashMap<crate::type_env::ScopeId, crate::type_env::TypeEnv>,
        all_symbols: &mut Vec<ResolvedSymbol>,
    ) -> Vec<Issue> {
        use php_ast::owned::StmtKind;
        let mut all_issues = Vec::new();
        if self.mode == AnalysisMode::Full {
            check_duplicate_declarations(
                &program.stmts,
                &file,
                source,
                source_map,
                &mut all_issues,
            );
            check_optional_before_required(
                &program.stmts,
                self.php_version,
                &file,
                source,
                source_map,
                &mut all_issues,
            );
            check_deprecated_syntax(&program.stmts, &file, source, source_map, &mut all_issues);
        }
        self.analyze_top_level_stmts_typed(
            &program.stmts,
            &file,
            source,
            source_map,
            &mut all_issues,
            type_envs,
            all_symbols,
        );

        // Analyze top-level executable statements in global scope.
        {
            use crate::flow_state::FlowState;
            use crate::stmt::StatementsAnalyzer;
            let mut ctx = FlowState::new();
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
            for stmt in program.stmts.iter() {
                let _scope = crate::db::ns_scope::enter(self.db, &file, stmt.span.start);
                match &stmt.kind {
                    StmtKind::Function(_)
                    | StmtKind::Class(_)
                    | StmtKind::Enum(_)
                    | StmtKind::Interface(_)
                    | StmtKind::Trait(_)
                    | StmtKind::Namespace(_)
                    | StmtKind::Use(_) => {}
                    _ => {
                        sa.analyze_stmt(stmt, &mut ctx);
                    }
                }
            }
            drop(sa);
            crate::diagnostics::emit_unused_variables(&ctx, &file, &mut all_issues);
            all_issues.extend(buf.into_all_issues());
        }

        all_issues
    }

    fn analyze_top_level_stmts(
        &self,
        stmts: &[php_ast::owned::Stmt],
        file: &Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
        all_issues: &mut Vec<Issue>,
        all_symbols: &mut Vec<ResolvedSymbol>,
    ) {
        use php_ast::owned::StmtKind;
        let mut guards: rustc_hash::FxHashSet<std::sync::Arc<str>> =
            rustc_hash::FxHashSet::default();
        for stmt in stmts.iter() {
            let _scope = crate::db::ns_scope::enter(self.db, file, stmt.span.start);
            match &stmt.kind {
                StmtKind::Function(decl) => {
                    self.analyze_fn_decl(
                        decl,
                        file,
                        source,
                        source_map,
                        all_issues,
                        Some(all_symbols),
                    );
                }
                StmtKind::Class(decl) => {
                    self.analyze_class_decl(
                        decl,
                        file,
                        source,
                        source_map,
                        all_issues,
                        Some(all_symbols),
                        &guards,
                    );
                }
                StmtKind::Enum(decl) => {
                    self.analyze_enum_decl(
                        decl,
                        file,
                        source,
                        source_map,
                        all_issues,
                        Some(all_symbols),
                    );
                }
                StmtKind::Interface(decl) => {
                    self.analyze_interface_decl(
                        decl,
                        file,
                        source,
                        source_map,
                        all_issues,
                        &guards,
                        Some(all_symbols),
                    );
                }
                StmtKind::Trait(decl) => {
                    self.analyze_trait_decl(
                        decl,
                        file,
                        source,
                        source_map,
                        all_issues,
                        Some(all_symbols),
                    );
                }
                StmtKind::Namespace(ns) => {
                    if let php_ast::owned::NamespaceBody::Braced(inner) = &ns.body {
                        self.analyze_top_level_stmts(
                            &inner.stmts,
                            file,
                            source,
                            source_map,
                            all_issues,
                            all_symbols,
                        );
                    }
                }
                StmtKind::Use(use_decl) => {
                    let mut navigation_facts = self.navigation_facts.borrow_mut();
                    check_use_decl_casing(
                        use_decl,
                        self.db,
                        file,
                        source,
                        source_map,
                        all_issues,
                        Some(&mut *all_symbols),
                        self.collect_navigation_facts
                            .then_some(&mut *navigation_facts),
                        None,
                        self.collect_symbols,
                        self.mode == AnalysisMode::Full,
                        self.record_reference_locations,
                    );
                }
                _ => {}
            }
            accumulate_class_exists_guard(stmt, self.db, file.as_ref(), &mut guards);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn analyze_top_level_stmts_typed(
        &self,
        stmts: &[php_ast::owned::Stmt],
        file: &Arc<str>,
        source: &str,
        source_map: &php_rs_parser::source_map::SourceMap,
        all_issues: &mut Vec<Issue>,
        type_envs: &mut rustc_hash::FxHashMap<crate::type_env::ScopeId, crate::type_env::TypeEnv>,
        all_symbols: &mut Vec<ResolvedSymbol>,
    ) {
        use php_ast::owned::StmtKind;
        let mut guards: rustc_hash::FxHashSet<std::sync::Arc<str>> =
            rustc_hash::FxHashSet::default();
        for stmt in stmts.iter() {
            let _scope = crate::db::ns_scope::enter(self.db, file, stmt.span.start);
            match &stmt.kind {
                StmtKind::Function(decl) => {
                    self.analyze_fn_decl_typed(
                        decl,
                        file,
                        source,
                        source_map,
                        all_issues,
                        type_envs,
                        all_symbols,
                    );
                }
                StmtKind::Class(decl) => {
                    self.analyze_class_decl_typed(
                        decl,
                        file,
                        source,
                        source_map,
                        all_issues,
                        type_envs,
                        all_symbols,
                        &guards,
                    );
                }
                StmtKind::Enum(decl) => {
                    self.analyze_enum_decl_typed(
                        decl,
                        file,
                        source,
                        source_map,
                        all_issues,
                        type_envs,
                        all_symbols,
                    );
                }
                StmtKind::Interface(decl) => {
                    self.analyze_interface_decl(
                        decl,
                        file,
                        source,
                        source_map,
                        all_issues,
                        &guards,
                        Some(all_symbols),
                    );
                }
                StmtKind::Trait(decl) => {
                    self.analyze_trait_decl_typed(
                        decl,
                        file,
                        source,
                        source_map,
                        all_issues,
                        type_envs,
                        all_symbols,
                    );
                }
                StmtKind::Namespace(ns) => {
                    if let php_ast::owned::NamespaceBody::Braced(inner) = &ns.body {
                        self.analyze_top_level_stmts_typed(
                            &inner.stmts,
                            file,
                            source,
                            source_map,
                            all_issues,
                            type_envs,
                            all_symbols,
                        );
                    }
                }
                StmtKind::Use(use_decl) => {
                    let mut navigation_facts = self.navigation_facts.borrow_mut();
                    check_use_decl_casing(
                        use_decl,
                        self.db,
                        file,
                        source,
                        source_map,
                        all_issues,
                        Some(&mut *all_symbols),
                        self.collect_navigation_facts
                            .then_some(&mut *navigation_facts),
                        None,
                        self.collect_symbols,
                        self.mode == AnalysisMode::Full,
                        self.record_reference_locations,
                    );
                }
                _ => {}
            }
            accumulate_class_exists_guard(stmt, self.db, file.as_ref(), &mut guards);
        }
    }
}

/// If `stmt` is an `if (!class_exists('X')) { throw/return; }` guard, insert
/// the proven-to-exist FQCN into `guards` so the immediately following class
/// declaration can skip the UndefinedClass check for that name.
pub(crate) fn accumulate_class_exists_guard(
    stmt: &php_ast::owned::Stmt,
    db: &dyn crate::db::MirDatabase,
    file: &str,
    guards: &mut rustc_hash::FxHashSet<std::sync::Arc<str>>,
) {
    use php_ast::ast::UnaryPrefixOp;
    use php_ast::owned::{ExprKind, StmtKind};

    let StmtKind::If(if_stmt) = &stmt.kind else {
        return;
    };
    // No else/elseif — we only handle the simple guard pattern.
    if !if_stmt.elseif_branches.is_empty() || if_stmt.else_branch.is_some() {
        return;
    }
    // Condition: `!class_exists(...)` / `!interface_exists(...)` / `!trait_exists(...)`
    let ExprKind::UnaryPrefix(u) = &if_stmt.condition.kind else {
        return;
    };
    if u.op != UnaryPrefixOp::BooleanNot {
        return;
    }
    let ExprKind::FunctionCall(call) = &u.operand.kind else {
        return;
    };
    let Some(fn_name) = call.name.kind.name_bare() else {
        return;
    };
    if !matches!(
        fn_name,
        "class_exists" | "interface_exists" | "trait_exists"
    ) {
        return;
    }
    // Then-body must diverge (throw or return).
    if !then_branch_diverges(&if_stmt.then_branch) {
        return;
    }
    if let Some(value) = call.args.first().and_then(|a| a.value()) {
        if let Some(fqcn) =
            crate::narrowing::extract_class_fqcn_from_expr(value, None, None, None, db, file)
        {
            guards.insert(fqcn);
        }
    }
}

fn then_branch_diverges(stmt: &php_ast::owned::Stmt) -> bool {
    use php_ast::owned::StmtKind;
    match &stmt.kind {
        StmtKind::Throw(_) => true,
        StmtKind::Return(_) => true,
        StmtKind::Block(block) => block
            .stmts
            .iter()
            .any(|s| matches!(s.kind, StmtKind::Throw(_) | StmtKind::Return(_))),
        _ => false,
    }
}

/// Turns a panic in one file's analysis into an issue on that file. Salsa
/// cancellation still unwinds; a panic propagated from another thread's query
/// is reported here too, since this file's result depends on it.
fn analyzer_error(file: Arc<str>, payload: Box<dyn std::any::Any + Send>) -> Issue {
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
    Issue::new(
        mir_issues::IssueKind::AnalyzerError { message },
        mir_types::Location::new(file, 1, 1, 0, 0),
    )
}
