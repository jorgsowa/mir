/// Statement analyzer — walks statement nodes threading context through
/// control flow (if/else, loops, try/catch, return).
mod blade;
mod control_flow;
mod declarations;
mod default_value;
mod expressions;
mod flow;
mod loops;
mod return_type;

pub(crate) use default_value::refers_to_constant;
pub(crate) use return_type::erase_templates_to_bounds;

use crate::ast_ext::NameResolveExt as _;
pub(crate) use flow::return_type_is_invalid;
pub(crate) use loops::infer_foreach_types;
pub(crate) use loops::resolve_iterator_item_types;
use loops::{vars_stabilized, Widened};
pub(crate) use return_type::named_object_return_compatible;
pub(crate) use return_type::resolve_union_for_file;
pub(crate) use return_type::resolve_union_for_file_native;
pub(crate) use return_type::resolve_union_for_file_with_templates;
pub(crate) use return_type::return_arrays_compatible;

use std::sync::Arc;

use crate::parser::docblock::parse_type_string;
use crate::reference_key::ReferenceKeyCache;

use php_ast::owned::{Expr, ExprKind, StmtKind};

use mir_issues::{Issue, IssueBuffer, IssueKind, Location};
use mir_types::{Atomic, Type};

use crate::body_analysis::AnalysisMode;
use crate::db::MirDatabase;
use crate::expr::ExpressionAnalyzer;
use crate::flow_state::FlowState;
use crate::php_version::PhpVersion;
use crate::symbol::{NavigationFact, ResolvedNavigationFact, ResolvedSymbol};

// ---------------------------------------------------------------------------
// VarAnnotation
// ---------------------------------------------------------------------------

/// Parsed `@var` annotation from a docblock preceding a statement.
struct VarAnnotation {
    /// `None` when no `$varname` was given — annotation applies to the statement's LHS.
    name: Option<String>,
    ty: mir_types::Type,
}

/// The `$name` (without `$`) of a simple `$x = expr;` statement LHS, if any.
fn simple_assignment_lhs(stmt: &php_ast::owned::Stmt) -> Option<&str> {
    let php_ast::owned::StmtKind::Expression(e) = &stmt.kind else {
        return None;
    };
    let php_ast::owned::ExprKind::Assign(a) = &e.kind else {
        return None;
    };
    if !matches!(&a.op, php_ast::ast::AssignOp::Assign) {
        return None;
    }
    let php_ast::owned::ExprKind::Variable(lhs_name) = &a.target.kind else {
        return None;
    };
    Some(lhs_name.trim_start_matches('$'))
}

/// Calls `f` with the name of every plain-variable leaf of a (nested) destructuring target.
fn for_each_destructured_var(target: &php_ast::owned::Expr, f: &mut impl FnMut(&str)) {
    let php_ast::owned::ExprKind::Array(elements) = &target.kind else {
        return;
    };
    for elem in elements.iter() {
        match &elem.value().kind {
            php_ast::owned::ExprKind::Variable(name) => f(name),
            php_ast::owned::ExprKind::Array(_) => for_each_destructured_var(elem.value(), f),
            _ => {}
        }
    }
}

/// Apply post-narrow: after `$x = expr()` or `static $x = expr;`, override the inferred type
/// with the annotated one. Named `@var Type $x` applies only when the target name matches. Bare
/// `@var Type` applies to a single simple LHS (it annotates the statement, not a specific
/// variable) — for a multi-var `static $a, $b;` declaration a bare annotation is ambiguous and
/// is skipped.
fn apply_post_narrow(stmt: &php_ast::owned::Stmt, annotation: &VarAnnotation, ctx: &mut FlowState) {
    let apply = |name: &str, ctx: &mut FlowState| match &annotation.name {
        Some(var_name) => {
            if name == var_name.as_str() {
                ctx.set_var(var_name.as_str(), annotation.ty.clone());
            }
        }
        None => ctx.set_var(name, annotation.ty.clone()),
    };

    match &stmt.kind {
        php_ast::owned::StmtKind::Expression(e) => {
            let php_ast::owned::ExprKind::Assign(a) = &e.kind else {
                return;
            };
            if !matches!(&a.op, php_ast::ast::AssignOp::Assign) {
                return;
            }
            match &a.target.kind {
                php_ast::owned::ExprKind::Variable(lhs_name) => {
                    apply(lhs_name.trim_start_matches('$'), ctx)
                }
                // Only a named annotation can pick its target out of a destructure.
                php_ast::owned::ExprKind::Array(_) if annotation.name.is_some() => {
                    for_each_destructured_var(&a.target, &mut |n| apply(n, ctx));
                }
                _ => {}
            }
        }
        php_ast::owned::StmtKind::StaticVar(vars) => {
            if annotation.name.is_some() {
                for sv in vars.iter() {
                    if let Some(name) = sv.name.as_str() {
                        apply(name.trim_start_matches('$'), ctx);
                    }
                }
            } else if let [sv] = vars.as_ref() {
                if let Some(name) = sv.name.as_str() {
                    apply(name.trim_start_matches('$'), ctx);
                }
            }
        }
        _ => {}
    }
}

/// Detects the "assign a closure literal, then immediately rebind it" idiom:
/// ```php
/// $copy = function (...) use (...) { ... };
/// return Closure::bind($copy, $newThis, Scope::class); // or `$x = ...`, or `$copy->bindTo($newThis, Scope::class)`
/// ```
/// (or `$copy->call($newThis)`) and classifies the rebind, so the closure body
/// (analyzed as part of `stmt`, the assignment) is checked against the rebound
/// scope/`$this` instead of its lexically enclosing class.
/// Deliberately narrow: only the statement immediately following the
/// assignment is considered, so nothing in between could have reassigned the
/// variable or invalidated the rebind.
fn closure_var_rebind(
    db: &dyn MirDatabase,
    file: &str,
    ctx: &FlowState,
    stmt: &php_ast::owned::Stmt,
    next: Option<&php_ast::owned::Stmt>,
) -> Option<crate::call::ClosureRebind> {
    let StmtKind::Expression(e) = &stmt.kind else {
        return None;
    };
    let ExprKind::Assign(assign) = &e.kind else {
        return None;
    };
    if !matches!(&assign.op, php_ast::ast::AssignOp::Assign) {
        return None;
    }
    let ExprKind::Variable(var_name) = &assign.target.kind else {
        return None;
    };
    if !matches!(
        &assign.value.kind,
        ExprKind::Closure(_) | ExprKind::ArrowFunction(_)
    ) {
        return None;
    }

    let next_expr: &Expr = match &next?.kind {
        StmtKind::Expression(e) => e,
        StmtKind::Return(Some(e)) => e,
        _ => return None,
    };
    let call_expr = match &next_expr.kind {
        ExprKind::Assign(a) => &a.value,
        _ => next_expr,
    };

    match &call_expr.kind {
        ExprKind::StaticMethodCall(smc) => {
            if !smc
                .class
                .kind
                .resolve_name_ref(db, file)?
                .eq_ignore_ascii_case("Closure")
            {
                return None;
            }
            let ExprKind::Identifier(method_name) = &smc.method.kind else {
                return None;
            };
            if !method_name.eq_ignore_ascii_case("bind") {
                return None;
            }
            let first_arg = smc.args.first()?.value()?;
            if !matches!(&first_arg.kind, ExprKind::Variable(v) if v == var_name) {
                return None;
            }
            let arg = |i: usize| smc.args.get(i).and_then(|a| a.value());
            crate::call::closure_rebind(db, file, ctx, arg(1), arg(2))
        }
        ExprKind::MethodCall(mc) => {
            if !matches!(&mc.object.kind, ExprKind::Variable(v) if v == var_name) {
                return None;
            }
            let ExprKind::Identifier(method_name) = &mc.method.kind else {
                return None;
            };
            let arg = |i: usize| mc.args.get(i).and_then(|a| a.value());
            if method_name.eq_ignore_ascii_case("bindTo") {
                crate::call::closure_rebind(db, file, ctx, arg(0), arg(1))
            } else if method_name.eq_ignore_ascii_case("call") {
                crate::call::closure_rebind(db, file, ctx, arg(0), None)
            } else {
                None
            }
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// StatementsAnalyzer
// ---------------------------------------------------------------------------

pub struct StatementsAnalyzer<'a> {
    pub db: &'a dyn MirDatabase,
    pub file: Arc<str>,
    pub source: &'a str,
    pub source_map: &'a php_rs_parser::source_map::SourceMap,
    pub issues: &'a mut IssueBuffer,
    pub symbols: Option<&'a mut Vec<ResolvedSymbol>>,
    pub navigation_facts: &'a std::cell::RefCell<Vec<NavigationFact>>,
    pub resolved_navigation_facts: &'a std::cell::RefCell<Vec<ResolvedNavigationFact>>,
    pub php_version: PhpVersion,
    pub mode: AnalysisMode,
    /// When false, `ResolvedSymbol` recording is skipped entirely. Set by
    /// pure inference walks whose caller discards the symbol buffer, so the
    /// walk doesn't clone a Type per reference just to drop it.
    pub collect_symbols: bool,
    /// When false, recorded symbols keep only navigation shape and use
    /// `Type::mixed()` instead of cloning the precise resolved type.
    pub capture_symbol_types: bool,
    /// When true, skip symbols that cannot map to a codebase-level
    /// [`crate::Name`] (currently variables only on the stmt side).
    pub codebase_symbols_only: bool,
    /// When false, skip recording reference-location postings.
    pub record_reference_locations: bool,
    /// When true, collect compact codebase-name navigation facts.
    pub collect_navigation_facts: bool,
    /// When true, collect compact typed facts for codebase symbol resolution.
    pub collect_resolved_navigation_facts: bool,
    /// Accumulated inferred return types for the current function.
    pub return_types: Vec<Type>,
    /// `(key type, value type)` for every `yield`/`yield from` seen so far in
    /// the current function body — see `ExpressionAnalyzer::yielded_types`.
    pub yielded_types: Vec<(Type, Type)>,
    /// Taint flow of the current function body — see `crate::taint::TaintSummary`.
    pub taint_summary: crate::taint::TaintSummary,
    /// Break-context stack: one entry per active loop/switch nesting level
    /// (both count towards break/continue level targeting in PHP).
    /// Each entry collects the context states at every `break`/switch-scoped
    /// `continue` targeting that level.
    break_ctx_stack: Vec<Vec<FlowState>>,
    /// Parallel to `break_ctx_stack`, collecting real-loop `continue` states.
    /// A continue may still reach the normal exit of a finite loop, but must
    /// not make the code after an infinite loop reachable.
    continue_ctx_stack: Vec<Vec<FlowState>>,
    /// Parallel to `break_ctx_stack`: `true` if the corresponding level is a
    /// real loop, `false` if it's a `switch`. `continue` behaves differently
    /// depending on which kind its target level is — see `analyze_continue_stmt`.
    loop_kind_stack: Vec<bool>,
    /// Per loop statement address, its last fixed point while an enclosing loop iterates (entries only widen).
    loop_seeds: rustc_hash::FxHashMap<usize, (loops::VarTypes, Widened)>,
    /// One frame per enclosing `try` with a `finally`, collecting the states at each `return` in it.
    finally_return_stack: Vec<Vec<FlowState>>,
    /// One frame per enclosing `try`, the taint of the messages its body throws.
    thrown_messages: Vec<crate::taint::Taint>,
    /// Snapshot of the installed plugin registry — see
    /// `ExpressionAnalyzer::plugins`.
    plugins: Option<std::sync::Arc<mir_plugin::PluginRegistry>>,
    /// Cache of the last `find_class_like` lookup done for `@var`-annotation
    /// alias expansion (`extract_var_annotation_from`), keyed by FQCN. Many
    /// consecutive `@var`-annotated statements within the same method/class
    /// body share the same `self_fqcn`; without this, each one repeats an
    /// `Arc<ClassDef>`-cloning workspace-index lookup that measurably added
    /// up across a large corpus (see the alias-expansion commit's perf note).
    class_like_cache: Option<(Arc<str>, Option<crate::db::ClassLike>)>,
    /// Cache of the last `find_function` lookup done for `@var`-annotation
    /// alias expansion in a free function's own body, mirroring
    /// `class_like_cache`.
    function_cache: Option<(
        Arc<str>,
        Option<Arc<mir_codebase::definitions::FunctionDef>>,
    )>,
    reference_key_cache: ReferenceKeyCache,
    /// Why each variable last assigned a mixed value has no type, for `UntracedTaint` reasons.
    pub(crate) untyped_origins: rustc_hash::FxHashMap<mir_types::Name, String>,
}

impl<'a> StatementsAnalyzer<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        db: &'a dyn MirDatabase,
        file: Arc<str>,
        source: &'a str,
        source_map: &'a php_rs_parser::source_map::SourceMap,
        issues: &'a mut IssueBuffer,
        symbols: Option<&'a mut Vec<ResolvedSymbol>>,
        navigation_facts: &'a std::cell::RefCell<Vec<NavigationFact>>,
        resolved_navigation_facts: &'a std::cell::RefCell<Vec<ResolvedNavigationFact>>,
        php_version: PhpVersion,
        mode: AnalysisMode,
    ) -> Self {
        Self {
            db,
            file,
            source,
            source_map,
            issues,
            symbols,
            navigation_facts,
            resolved_navigation_facts,
            php_version,
            mode,
            collect_symbols: true,
            capture_symbol_types: true,
            codebase_symbols_only: false,
            record_reference_locations: true,
            collect_navigation_facts: false,
            collect_resolved_navigation_facts: false,
            return_types: Vec::new(),
            yielded_types: Vec::new(),
            taint_summary: crate::taint::TaintSummary::default(),
            break_ctx_stack: Vec::new(),
            continue_ctx_stack: Vec::new(),
            loop_kind_stack: Vec::new(),
            loop_seeds: rustc_hash::FxHashMap::default(),
            finally_return_stack: Vec::new(),
            thrown_messages: Vec::new(),
            plugins: mir_plugin::snapshot(),
            class_like_cache: None,
            function_cache: None,
            reference_key_cache: ReferenceKeyCache::default(),
            untyped_origins: rustc_hash::FxHashMap::default(),
        }
    }

    /// `find_class_like(fqcn)`, memoized against the immediately preceding
    /// call — cheap when consecutive calls share the same FQCN (the common
    /// case: many `@var`-annotated statements in the same method body).
    fn cached_class_like(&mut self, fqcn: &str) -> Option<&crate::db::ClassLike> {
        let hit = self
            .class_like_cache
            .as_ref()
            .is_some_and(|(cached_fqcn, _)| cached_fqcn.as_ref() == fqcn);
        if !hit {
            let resolved =
                crate::db::find_class_like(self.db, crate::db::Fqcn::from_str(self.db, fqcn));
            self.class_like_cache = Some((Arc::from(fqcn), resolved));
        }
        self.class_like_cache
            .as_ref()
            .and_then(|(_, cl)| cl.as_ref())
    }

    /// `find_function(fqn)`, memoized against the immediately preceding call —
    /// mirrors `cached_class_like` for the free-function `@var` alias-expansion
    /// fallback below.
    fn cached_function(
        &mut self,
        fqn: &str,
    ) -> Option<Arc<mir_codebase::definitions::FunctionDef>> {
        let hit = self
            .function_cache
            .as_ref()
            .is_some_and(|(cached_fqn, _)| cached_fqn.as_ref() == fqn);
        if !hit {
            let resolved =
                crate::db::find_function(self.db, crate::db::Fqcn::from_str(self.db, fqn));
            self.function_cache = Some((Arc::from(fqn), resolved));
        }
        self.function_cache.as_ref().and_then(|(_, f)| f.clone())
    }

    /// Analyzes a branch that type narrowing proves unreachable, from the
    /// state before narrowing, only to record its references: the types may
    /// come from docblocks the runtime doesn't enforce. Issues and every
    /// other effect on the enclosing analysis are discarded.
    pub(crate) fn analyze_impossible_branch(
        &mut self,
        stmt: &php_ast::owned::Stmt,
        pre_narrowing: &FlowState,
    ) {
        if self.mode != AnalysisMode::Full || !self.record_reference_locations {
            return;
        }
        let issues = self.issues.issue_count();
        let returns = self.return_types.len();
        let yields = self.yielded_types.len();
        let loop_exits = self.loop_exit_marks();
        let taint_summary = self.taint_summary.clone();
        let mut dead_ctx = pre_narrowing.branch();
        dead_ctx.diverges = false;
        self.analyze_stmt(stmt, &mut dead_ctx);
        self.issues.truncate_to(issues);
        self.return_types.truncate(returns);
        self.yielded_types.truncate(yields);
        self.truncate_loop_exits(loop_exits);
        self.taint_summary = taint_summary;
    }

    /// Current depth of every `break`/`continue` frame, for [`Self::truncate_loop_exits`].
    fn loop_exit_marks(&self) -> (Vec<usize>, Vec<usize>) {
        (
            self.break_ctx_stack.iter().map(Vec::len).collect(),
            self.continue_ctx_stack.iter().map(Vec::len).collect(),
        )
    }

    /// Drops the `break`/`continue` states dead code recorded since `marks`.
    fn truncate_loop_exits(&mut self, (breaks, continues): (Vec<usize>, Vec<usize>)) {
        for (frame, len) in self.break_ctx_stack.iter_mut().zip(breaks) {
            frame.truncate(len);
        }
        for (frame, len) in self.continue_ctx_stack.iter_mut().zip(continues) {
            frame.truncate(len);
        }
    }

    /// Removes and returns the `break`/`continue` states recorded since `marks`.
    fn split_loop_exits(&mut self, (breaks, continues): &(Vec<usize>, Vec<usize>)) -> LoopExits {
        let split = |stack: &mut Vec<Vec<FlowState>>, marks: &[usize]| {
            stack
                .iter_mut()
                .zip(marks)
                .map(|(frame, len)| frame.split_off(*len))
                .collect()
        };
        (
            split(&mut self.break_ctx_stack, breaks),
            split(&mut self.continue_ctx_stack, continues),
        )
    }

    /// Puts back states taken by [`Self::split_loop_exits`].
    fn extend_loop_exits(&mut self, (breaks, continues): LoopExits) {
        for (frame, states) in self.break_ctx_stack.iter_mut().zip(breaks) {
            frame.extend(states);
        }
        for (frame, states) in self.continue_ctx_stack.iter_mut().zip(continues) {
            frame.extend(states);
        }
    }

    pub fn analyze_stmts(&mut self, stmts: &[php_ast::owned::Stmt], ctx: &mut FlowState) {
        self.analyze_stmts_observed(stmts, ctx, &mut |_| {});
    }

    /// [`Self::analyze_stmts`], calling `after_each` with the state after every reachable statement.
    pub(crate) fn analyze_stmts_observed(
        &mut self,
        stmts: &[php_ast::owned::Stmt],
        ctx: &mut FlowState,
        after_each: &mut dyn FnMut(&FlowState),
    ) {
        ctx.skips_global_writers =
            ctx.summarizing_taint || self.mode != crate::body_analysis::AnalysisMode::Full;
        let output_mode = !ctx.non_html_response && control_flow::has_escaped_html_mode(stmts);
        ctx.non_html_response |= output_mode;
        for (i, stmt) in stmts.iter().enumerate() {
            if ctx.diverges && !self.is_close_tag_nop(stmt) {
                let (line, col_start) = self.offset_to_line_col(stmt.span.start);
                let (line_end, col_end) = if stmt.span.start < stmt.span.end {
                    let (end_line, end_col) = self.offset_to_line_col(stmt.span.end);
                    (end_line, end_col)
                } else {
                    (line, col_start + 1)
                };
                self.issues.add(
                    Issue::new(
                        IssueKind::UnreachableCode,
                        Location {
                            file: self.file.clone(),
                            line,
                            line_end,
                            col_start,
                            col_end: crate::diagnostics::clamp_col_end(
                                line, line_end, col_start, col_end,
                            ),
                        },
                    )
                    .with_snippet(
                        crate::parser::span_text(self.source, stmt.span).unwrap_or_default(),
                    ),
                );
                // Dead code is analyzed so symbol queries resolve, but it must
                // not report issues or count as a usage of any member.
                let mark = self.issues.issue_count();
                let records_refs = std::mem::replace(&mut self.record_reference_locations, false);
                let loop_exits = self.loop_exit_marks();
                let mut dead_ctx = ctx.clone();
                dead_ctx.diverges = false;
                self.analyze_stmts(&stmts[i..], &mut dead_ctx);
                self.record_reference_locations = records_refs;
                self.issues.truncate_to(mark);
                self.truncate_loop_exits(loop_exits);
                break;
            }

            match closure_var_rebind(self.db, &self.file, ctx, stmt, stmts.get(i + 1)) {
                Some(rebind) => {
                    let guard =
                        crate::flow_state::ScopeOverrideGuard::apply_rebind(ctx, self.db, &rebind);
                    self.analyze_stmt(stmt, ctx);
                    guard.restore(ctx);
                }
                None => self.analyze_stmt(stmt, ctx),
            }
            after_each(ctx);
        }
        if output_mode {
            ctx.non_html_response = false;
        }
    }

    /// A `?>` that does not end a statement is a `Nop`, like a stray `;`, but is not code.
    fn is_close_tag_nop(&self, stmt: &php_ast::owned::Stmt) -> bool {
        matches!(stmt.kind, StmtKind::Nop)
            && self
                .source
                .get(stmt.span.start as usize..)
                .is_some_and(|rest| rest.starts_with("?>"))
    }

    pub fn analyze_stmt(&mut self, stmt: &php_ast::owned::Stmt, ctx: &mut FlowState) {
        crate::recursion::ensure_stack(|| self.analyze_stmt_inner(stmt, ctx));
    }

    fn analyze_stmt_inner(&mut self, stmt: &php_ast::owned::Stmt, ctx: &mut FlowState) {
        if ctx.redirect_fallthrough.is_some() && runs_code(stmt) {
            self.report_code_after_redirect(ctx);
        }
        let doc = crate::parser::find_preceding_docblock(self.source, stmt.span.start);
        let suppressions = self.extract_suppressions_from(doc);
        let before = self.issues.issue_count();

        let var_annotations = self.extract_var_annotations_from(
            doc,
            ctx.self_fqcn.as_deref(),
            ctx.template_method().map(|m| &**m),
            ctx.template_function().map(|f| &**f),
        );

        // Pre-narrow: `@var Type $varname` before any statement narrows that variable.
        for ann in &var_annotations {
            // UndefinedDocblockClass: `@var` names a class that doesn't exist;
            // otherwise record it as a `cls:` reference so a class named only
            // via a local `@var` assertion isn't falsely flagged UnusedClass.
            for atomic in &ann.ty.types {
                if let Atomic::TNamedObject { fqcn, type_params } = atomic {
                    if crate::diagnostics::is_docblock_keyword(fqcn.as_ref()) {
                        continue;
                    }
                    let (line, line_end, col_start, col_end) = self.span_to_location(stmt.span);
                    if !crate::db::class_exists(
                        self.db,
                        crate::diagnostics::docblock_class_part(fqcn.as_ref()),
                    ) {
                        self.issues.add(Issue::new(
                            IssueKind::UndefinedDocblockClass {
                                name: fqcn.to_string(),
                            },
                            Location {
                                file: self.file.clone(),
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
                                symbol_key: self.reference_key_cache.class(fqcn.as_ref()),
                                file: self.file.clone(),
                                line,
                                col_start,
                                col_end: crate::diagnostics::clamp_col_end(
                                    line, line_end, col_start, col_end,
                                ),
                            });
                        }
                        // Arity mismatch: `@var TypedMap<string>` against a
                        // class declaring 2 template params. A caller
                        // supplying NO type args at all (`@var TypedMap`) is
                        // the legitimate bare-generic-reference shorthand and
                        // deliberately not flagged here — only a supplied,
                        // wrong-length argument list is an error.
                        if !type_params.is_empty() {
                            let declared_count =
                                crate::db::class_template_params(self.db, fqcn.as_ref())
                                    .map(|tps| tps.len())
                                    .unwrap_or(0);
                            if declared_count != type_params.len() {
                                self.issues.add(Issue::new(
                                    IssueKind::InvalidDocblock {
                                        message: format!(
                                            "{fqcn} expects {declared_count} template argument(s), got {}",
                                            type_params.len()
                                        ),
                                    },
                                    Location {
                                        file: self.file.clone(),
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
            }
            if let Some(ref name) = ann.name {
                // `@var T $x` over `$x = f($x)` types the result; the right-hand side still reads the old `$x`.
                if simple_assignment_lhs(stmt) == Some(name.as_str()) && ctx.var_is_defined(name) {
                    continue;
                }
                let current = ctx.get_var(name.as_str());
                // `@var` is normally a legitimate widening/narrowing assertion
                // (e.g. `Animal` -> `Dog`) that must stay silent — only flag it
                // when the two types share NO possible overlap at all (e.g.
                // `string` vs `int`), using coarse PHP type families so this
                // never fires on object narrowing (both sides just map to the
                // same OBJECT family bit) or on mixed/template/unknown types
                // (family mask 0, treated as "nothing to compare").
                let current_mask = crate::body_analysis::type_family_mask(&current);
                let ann_mask = crate::body_analysis::type_family_mask(&ann.ty);
                if current_mask != 0 && ann_mask != 0 && current_mask & ann_mask == 0 {
                    let (line, line_end, col_start, col_end) = self.span_to_location(stmt.span);
                    self.issues.add(Issue::new(
                        IssueKind::DocblockTypeContradiction {
                            expr: format!("@var {} ${name}", ann.ty),
                            declared: current.to_string(),
                        },
                        Location {
                            file: self.file.clone(),
                            line,
                            line_end,
                            col_start,
                            col_end: crate::diagnostics::clamp_col_end(
                                line, line_end, col_start, col_end,
                            ),
                        },
                    ));
                }
                // `@var T $obj->prop` refines the property, not a variable.
                match name.rsplit_once("->") {
                    Some((obj, prop)) => ctx.set_prop_refined(obj, prop, ann.ty.clone()),
                    None => {
                        // Not a write: a `@var` for a name never otherwise defined must not
                        // surface as UnusedVariable.
                        if !ctx.var_is_defined(name) {
                            ctx.mark_read(mir_types::Name::from(name.as_str()));
                        }
                        ctx.set_var(name.as_str(), ann.ty.clone());
                    }
                }
            }
        }

        // Check `@mir-check` directives
        let mir_checks = self.extract_mir_checks_from(doc);
        let (line, line_end, col_start, col_end) = self.span_to_location(stmt.span);
        for (expr_text, expected_str) in mir_checks {
            let mut expected_raw = parse_type_string(&expected_str);
            if let Some(fqcn) = ctx.self_fqcn.as_deref() {
                expected_raw = crate::collector::fill_self_static_parent(expected_raw, fqcn);
            }
            // Resolve the expected type through the file's namespace/imports so that
            // `\Foo\Bar` in a @mir-check directive matches the stored `Foo\Bar` (sans `\`).
            let expected = resolve_union_for_file(expected_raw, self.db, &self.file);
            let actual_raw = self.expr_analyzer(ctx).eval_check_expr(&expr_text, ctx);
            if !mir_check_matches(&expected, &actual_raw) {
                self.issues.add(Issue::new(
                    IssueKind::TypeCheckMismatch {
                        var: expr_text,
                        expected: expected.to_string(),
                        actual: widen_for_check(actual_raw).to_string(),
                    },
                    Location {
                        file: self.file.clone(),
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

        // Emit `@trace $var` directives
        if let Some(doc_str) = doc.filter(|d| d.contains("trace")) {
            let trace_vars = crate::parser::DocblockParser::parse(doc_str).trace_vars;
            for var_name in trace_vars {
                let ty = ctx.get_var(&var_name);
                self.issues.add(Issue::new(
                    IssueKind::Trace {
                        variable: var_name,
                        type_info: ty.to_string(),
                    },
                    Location {
                        file: self.file.clone(),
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

        match &stmt.kind {
            // ---- Expression statement ----------------------------------------
            StmtKind::Expression(expr) => {
                // @template on a closure or arrow function is not valid
                if matches!(
                    expr.kind,
                    php_ast::owned::ExprKind::Closure(_)
                        | php_ast::owned::ExprKind::ArrowFunction(_)
                ) {
                    if let Some(raw_doc) = doc {
                        let parsed = crate::parser::DocblockParser::parse(raw_doc);
                        if let Some(&(tag_start, tag_end)) = parsed.template_spans.first() {
                            let doc_start = self.source[..stmt.span.start as usize]
                                .rfind(raw_doc)
                                .unwrap_or(0) as u32;
                            let (line, line_end, col_start, col_end) = self.span_to_location(
                                php_ast::Span::new(doc_start + tag_start, doc_start + tag_end),
                            );
                            self.issues.add(Issue::new(
                                IssueKind::InvalidDocblock {
                                    message: "@template annotations are not supported on closures or arrow functions".to_string(),
                                },
                                Location {
                                    file: self.file.clone(),
                                    line,
                                    line_end,
                                    col_start,
                                    col_end,
                                },
                            ));
                        }
                    }
                }
                self.analyze_expression_stmt(expr, ctx);
            }

            // ---- Echo ---------------------------------------------------------
            StmtKind::Echo(exprs) => {
                self.analyze_echo_stmt(exprs, stmt.span, ctx);
            }

            // ---- Return -------------------------------------------------------
            StmtKind::Return(opt_expr) => {
                self.analyze_return_stmt(opt_expr, stmt, ctx);
                if let Some(frame) = self.finally_return_stack.last_mut() {
                    frame.push(ctx.clone());
                }
            }

            // ---- Throw --------------------------------------------------------
            StmtKind::Throw(expr) => {
                self.analyze_throw_stmt(expr, stmt.span, ctx);
            }

            // ---- If -----------------------------------------------------------
            StmtKind::If(if_stmt) => {
                self.analyze_if_stmt(if_stmt, ctx);
            }

            // ---- While --------------------------------------------------------
            StmtKind::While(w) => {
                self.analyze_while_stmt(w, ctx);
            }

            // ---- Do-while -----------------------------------------------------
            StmtKind::DoWhile(dw) => {
                self.analyze_dowhile_stmt(dw, ctx);
            }

            // ---- For ----------------------------------------------------------
            StmtKind::For(f) => {
                self.analyze_for_stmt(f, ctx);
            }

            // ---- Foreach ------------------------------------------------------
            StmtKind::Foreach(fe) => {
                self.analyze_foreach_stmt(fe, stmt, ctx);
            }

            // ---- Switch -------------------------------------------------------
            StmtKind::Switch(sw) => {
                self.analyze_switch_stmt(sw, ctx);
            }

            // ---- Try/catch/finally -------------------------------------------
            StmtKind::TryCatch(tc) => {
                self.analyze_trycatch_stmt(tc, ctx);
            }

            // ---- Block --------------------------------------------------------
            StmtKind::Block(block) => {
                self.analyze_stmts(&block.stmts, ctx);
            }

            // ---- Break --------------------------------------------------------
            StmtKind::Break(level) => {
                self.analyze_break_stmt(ctx, break_continue_level(level));
            }

            // ---- Continue ----------------------------------------------------
            StmtKind::Continue(level) => {
                self.analyze_continue_stmt(ctx, break_continue_level(level));
            }

            // ---- Unset --------------------------------------------------------
            StmtKind::Unset(vars) => {
                self.analyze_unset_stmt(vars, ctx);
            }

            // ---- Static variable declaration ---------------------------------
            StmtKind::StaticVar(vars) => {
                self.analyze_static_var_stmt(vars, ctx);
            }

            // ---- Global declaration ------------------------------------------
            StmtKind::Global(vars) => {
                self.analyze_global_stmt(vars, ctx);
            }

            // ---- Declare -----------------------------------------------------
            StmtKind::Declare(d) => {
                self.analyze_declare_stmt(d, ctx);
            }

            // ---- Nested declarations (inside function bodies) ----------------
            StmtKind::Function(decl) => {
                self.analyze_function_decl_stmt(decl, ctx);
            }

            StmtKind::Class(decl) => {
                self.analyze_class_decl_stmt(decl, ctx);
            }

            StmtKind::Interface(_) | StmtKind::Trait(_) | StmtKind::Enum(_) => {
                // Interfaces/traits/enums are collected in definition collection — skip here
            }

            // ---- Namespace / use (at file level, already handled in definition
            // collection; braced namespace bodies are walked by
            // `BodyAnalyzer::analyze_global_exec` / `analyze_top_level_stmts`) --
            StmtKind::Namespace(_) | StmtKind::Use(_) => {}

            StmtKind::Const(items) => {
                for item in items.iter() {
                    self.record_global_const_decl_name(item);
                }
            }

            // ---- Inert --------------------------------------------------------
            StmtKind::InlineHtml(html) => {
                self.check_blade_raw_echoes(html, stmt.span.start, ctx);
            }

            StmtKind::Nop | StmtKind::Goto(_) | StmtKind::Label(_) | StmtKind::HaltCompiler(_) => {}

            StmtKind::Error => {}
            _ => {}
        }

        // Post-narrow: after `$x = expr()`, override the inferred type if annotated.
        for ann in &var_annotations {
            // An annotation that exactly matches the inferred (widened) type
            // of a simple assignment adds nothing — UnnecessaryVarAnnotation.
            // Narrowing or widening annotations stay silent.
            if self.mode == AnalysisMode::Full {
                if let Some(lhs) = simple_assignment_lhs(stmt) {
                    let applies = ann.name.as_deref().is_none_or(|n| n == lhs);
                    if applies {
                        let ann_ty = crate::expr::helpers::resolve_named_objects_in_union(
                            ann.ty.clone(),
                            self.db,
                            self.file.as_ref(),
                        );
                        // Exact comparison, NO literal widening: `@var string`
                        // on `$s = 'hello'` deliberately widens the literal
                        // (it changes conditional-return resolution), so it is
                        // not unnecessary.
                        let inferred = ctx.get_var(lhs);
                        if !inferred.is_mixed() && inferred.to_string() == ann_ty.to_string() {
                            self.issues.add(Issue::new(
                                IssueKind::UnnecessaryVarAnnotation {
                                    var: lhs.to_string(),
                                },
                                Location {
                                    file: self.file.clone(),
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
            // A non-mixed `@var` on `$x = expr` is the author's explicit type for `$x`.
            if !ann.ty.is_mixed() {
                if let (Some(lhs), php_ast::owned::StmtKind::Expression(e)) =
                    (simple_assignment_lhs(stmt), &stmt.kind)
                {
                    if ann.name.as_deref().is_none_or(|n| n == lhs) {
                        let (line, _, col, _) = self.span_to_location(e.span);
                        self.issues.suppress_range_where(before, |i| {
                            matches!(&i.kind, IssueKind::MixedAssignment { var } if var == lhs)
                                && i.location.line == line
                                && i.location.col_start == col
                        });
                    }
                }
            }
            apply_post_narrow(stmt, ann, ctx);
        }

        if let Some(plugins) = self.plugins.clone() {
            if plugins.hooks().after_statement_analysis {
                let file = self.file.clone();
                let mut event = mir_plugin::AfterStatementAnalysisEvent {
                    stmt,
                    file: file.as_ref(),
                    issues: Vec::new(),
                };
                plugins.after_statement_analysis(&mut event);
                let issues = event.issues;
                self.emit_plugin_issues(issues, stmt.span);
            }
        }

        // Runs after the plugin hook so statement-level `@mir-suppress` also
        // covers plugin-raised issues.
        if !suppressions.is_empty() {
            self.issues.suppress_range(before, &suppressions);
        }
    }

    /// Convert plugin-raised issues into diagnostics — statement-level twin
    /// of `ExpressionAnalyzer::emit_plugin_issues`.
    fn emit_plugin_issues(
        &mut self,
        issues: Vec<mir_plugin::PluginIssue>,
        default_span: php_ast::Span,
    ) {
        for pi in issues {
            let span = pi.span.unwrap_or(default_span);
            let (line, line_end, col_start, col_end) = self.span_to_location(span);
            let mut issue = Issue::new(
                IssueKind::PluginIssue {
                    name: pi.name,
                    message: pi.message,
                },
                Location {
                    file: self.file.clone(),
                    line,
                    line_end,
                    col_start,
                    col_end: crate::diagnostics::clamp_col_end(line, line_end, col_start, col_end),
                },
            );
            issue.severity = pi.severity;
            if let Some(text) = crate::parser::span_text(self.source, span) {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    issue.snippet = Some(trimmed.to_string());
                }
            }
            self.issues.add(issue);
        }
    }

    // -----------------------------------------------------------------------
    // Helper: create a short-lived ExpressionAnalyzer borrowing our fields
    // -----------------------------------------------------------------------

    pub(crate) fn expr_analyzer<'b>(&'b mut self, ctx: &FlowState) -> ExpressionAnalyzer<'b>
    where
        'a: 'b,
    {
        let mut ea = ExpressionAnalyzer::new(
            self.db,
            self.file.clone(),
            self.source,
            self.source_map,
            self.issues,
            self.symbols.as_deref_mut(),
            self.navigation_facts,
            self.resolved_navigation_facts,
            self.php_version,
            self.mode,
            &mut self.yielded_types,
            &mut self.taint_summary,
            &mut self.reference_key_cache,
            &mut self.untyped_origins,
        );
        ea.strict_types = ctx.strict_types;
        ea.collect_symbols = self.collect_symbols;
        ea.capture_symbol_types = self.capture_symbol_types;
        ea.codebase_symbols_only = self.codebase_symbols_only;
        ea.record_reference_locations = self.record_reference_locations;
        ea.collect_navigation_facts = self.collect_navigation_facts;
        ea.collect_resolved_navigation_facts = self.collect_resolved_navigation_facts;
        ea
    }

    fn record_symbol_for_var(&mut self, span: php_ast::Span, var_name: &str, ty: Type) {
        use crate::symbol::ReferenceKind;
        if self.collect_resolved_navigation_facts {
            self.resolved_navigation_facts
                .borrow_mut()
                .push(ResolvedNavigationFact {
                    span,
                    expr_span: None,
                    kind: ReferenceKind::Variable(Arc::from(var_name)),
                    resolved_type: self.symbol_type(ty.clone()),
                });
        }
        if !self.collect_symbols {
            return;
        }
        if self.codebase_symbols_only {
            return;
        }
        let resolved_type = self.symbol_type(ty);
        if let Some(symbols) = self.symbols.as_deref_mut() {
            symbols.push(ResolvedSymbol {
                file: self.file.clone(),
                span,
                expr_span: None,
                kind: ReferenceKind::Variable(Arc::from(var_name)),
                resolved_type,
            });
        }
    }

    fn record_global_const_decl_name(&mut self, item: &php_ast::owned::ConstItem) {
        let Some(name) = item.name.as_str().filter(|n| !n.is_empty()) else {
            return;
        };
        let span = item.name.span;
        let fqn: Arc<str> = match self.db.file_namespace(self.file.as_ref()) {
            Some(ns) => format!("{ns}\\{name}").into(),
            None => Arc::from(name),
        };
        self.record_symbol(
            span,
            crate::symbol::ReferenceKind::GlobalConstant(fqn),
            Type::mixed(),
        );
    }

    pub(crate) fn record_symbol(
        &mut self,
        span: php_ast::Span,
        kind: crate::symbol::ReferenceKind,
        ty: Type,
    ) {
        let name = kind.to_name();
        if self.codebase_symbols_only && name.is_none() {
            return;
        }
        if self.collect_navigation_facts {
            if let Some(name) = name.clone() {
                self.navigation_facts.borrow_mut().push(NavigationFact {
                    span,
                    expr_span: None,
                    name,
                });
            }
        }
        if self.collect_resolved_navigation_facts {
            self.resolved_navigation_facts
                .borrow_mut()
                .push(ResolvedNavigationFact {
                    span,
                    expr_span: None,
                    kind: kind.clone(),
                    resolved_type: self.symbol_type(ty.clone()),
                });
        }
        if !self.collect_symbols {
            return;
        }
        let resolved_type = self.symbol_type(ty);
        if let Some(symbols) = self.symbols.as_deref_mut() {
            symbols.push(ResolvedSymbol {
                file: self.file.clone(),
                span,
                expr_span: None,
                kind,
                resolved_type,
            });
        }
    }

    fn symbol_type(&self, ty: Type) -> Type {
        if self.capture_symbol_types {
            ty
        } else {
            Type::mixed()
        }
    }

    fn offset_to_line_col(&self, offset: u32) -> (u32, u16) {
        crate::diagnostics::offset_to_line_col(self.source, offset, self.source_map)
    }

    /// Convert a span to Location (line, line_end, col_start, col_end).
    fn span_to_location(&self, span: php_ast::Span) -> (u32, u32, u16, u16) {
        let (line, col_start) = self.offset_to_line_col(span.start);
        let (line_end, col_end) = if span.start < span.end {
            self.offset_to_line_col(span.end)
        } else {
            (line, col_start)
        };
        (line, line_end, col_start, col_end)
    }

    /// Emit `UndefinedClass` for a `Name` AST node if the resolved class does not exist.
    fn check_name_undefined_class(&mut self, name: &php_ast::owned::Name) {
        let resolved = crate::ast_ext::resolve_ast_name(name, self.db, &self.file);
        if matches!(resolved.as_str(), "self" | "static" | "parent") {
            return;
        }
        if crate::db::class_exists(self.db, &resolved) {
            return;
        }
        let span = name.span;
        let (line, col_start) = self.offset_to_line_col(span.start);
        let (line_end, col_end) = self.offset_to_line_col(span.end);
        self.issues.add(Issue::new(
            IssueKind::UndefinedClass { name: resolved },
            Location {
                file: self.file.clone(),
                line,
                line_end,
                col_start,
                col_end: crate::diagnostics::clamp_col_end(line, line_end, col_start, col_end),
            },
        ));
    }

    /// Record `resolved` as referenced, if it names a real class/interface/
    /// trait/enum. Used for an anonymous class's `extends`/`implements`/
    /// `use` targets, which — unlike a top-level class (checked via
    /// `check_name_class`/`check_trait_constraints`, both of which record
    /// refs) — are never collected into the codebase, so nothing else ever
    /// marks these names as used. Without this, a class/trait reachable only
    /// through an anonymous class's clause is falsely treated as unreferenced.
    pub(crate) fn record_class_like_ref(&mut self, resolved: &str, span: php_ast::Span) {
        if self.mode != AnalysisMode::Full
            || !self.record_reference_locations
            || !crate::db::class_exists(self.db, resolved)
        {
            return;
        }
        let (line, col_start) = self.offset_to_line_col(span.start);
        let (line_end, col_end) = self.offset_to_line_col(span.end);
        self.db.record_reference_location(crate::db::RefLoc {
            symbol_key: self.reference_key_cache.class(resolved),
            file: self.file.clone(),
            line,
            col_start,
            col_end: crate::diagnostics::clamp_col_end(line, line_end, col_start, col_end),
        });
    }

    /// Emit `UndefinedTrait` for a `use` clause's trait name if it does not
    /// resolve to a real trait. Used by anonymous (and nested named) class
    /// declarations, which — unlike a top-level class — are never collected
    /// into the codebase, so `check_trait_constraints`'s definition-based
    /// walk never sees them.
    pub(crate) fn check_name_undefined_trait(&mut self, name: &php_ast::owned::Name) {
        let resolved = crate::ast_ext::resolve_ast_name(name, self.db, &self.file);
        if crate::db::class_exists(self.db, &resolved) {
            return;
        }
        let span = name.span;
        let (line, col_start) = self.offset_to_line_col(span.start);
        let (line_end, col_end) = self.offset_to_line_col(span.end);
        self.issues.add(Issue::new(
            IssueKind::UndefinedTrait { name: resolved },
            Location {
                file: self.file.clone(),
                line,
                line_end,
                col_start,
                col_end: crate::diagnostics::clamp_col_end(line, line_end, col_start, col_end),
            },
        ));
    }

    // -----------------------------------------------------------------------
    // @psalm-suppress / @suppress per-statement
    // -----------------------------------------------------------------------

    /// Extract suppression names from a parsed docblock string.
    fn extract_suppressions_from(&self, doc: Option<&str>) -> Vec<String> {
        let Some(doc) = doc else {
            return vec![];
        };
        let mut suppressions = Vec::new();
        for line in doc.lines() {
            let line = line.trim().trim_start_matches('*').trim();
            let rest = if let Some(r) = line.strip_prefix("@psalm-suppress ") {
                r
            } else if let Some(r) = line.strip_prefix("@suppress ") {
                r
            } else {
                continue;
            };
            for name in rest.split_whitespace() {
                suppressions.push(name.to_string());
            }
        }
        suppressions
    }

    fn extract_mir_checks_from(&self, doc: Option<&str>) -> Vec<(String, String)> {
        let Some(doc) = doc.filter(|d| d.contains("mir-check")) else {
            return vec![];
        };
        crate::parser::DocblockParser::parse(doc).mir_checks
    }

    /// Extract a `@var` annotation from a parsed docblock string.
    /// The type is resolved through the file's imports/namespace.
    /// `self_fqcn` — the class/interface/trait/enum whose body is currently
    /// being analysed (`FlowState::self_fqcn`), if any — supplies that
    /// class-like's own `@psalm-type`/`@phpstan-type` aliases so a bare
    /// `@var Result $x` expands exactly like a `@param`/`@return` reference
    /// to the same alias already does (see `collector::build_method_storage`
    /// / the "expand aliases first, then resolve" precedent). Expansion runs
    /// before `resolve_union_for_file` so the `UndefinedDocblockClass`/
    /// reference-recording checks in `analyze_stmt` see the real referenced
    /// class(es), not the opaque alias name. When `self_fqcn` is `None` (a
    /// free function's body, or a nested function decl that doesn't set
    /// `current_function_fqn`), `current_function_fqn` supplies that
    /// function's own `@psalm-type`/`@phpstan-type` aliases the same way.
    fn extract_var_annotations_from(
        &mut self,
        doc: Option<&str>,
        self_fqcn: Option<&str>,
        current_method_name: Option<&str>,
        current_function_fqn: Option<&str>,
    ) -> Vec<VarAnnotation> {
        // Every `@var` form (`@psalm-var`, `@phpstan-var`) names "var".
        let Some(doc) = doc.filter(|d| d.contains("var")) else {
            return Vec::new();
        };
        let parsed = crate::parser::DocblockParser::parse(doc);
        if parsed.var_tags.is_empty() {
            return Vec::new();
        }
        // Template params visible at this point: the enclosing class's own
        // (for a generic class referenced inside any of its methods) plus
        // the current method's own (a per-method `@template`) — a bare name
        // matching either must become a TTemplateParam, not get treated as
        // an ordinary (and namespace-mis-qualified) class reference. E.g.
        // `/** @var T */` inside a method of `class Box { @template T }`.
        let mut template_names: rustc_hash::FxHashSet<String> = rustc_hash::FxHashSet::default();
        let mut template_params: Vec<mir_codebase::definitions::TemplateParam> = Vec::new();
        let defining_entity = self_fqcn.or(current_function_fqn).unwrap_or_default();
        let mut tags = parsed.var_tags;
        if let Some(fqcn) = self_fqcn {
            if let Some(class_like) = self.cached_class_like(fqcn) {
                let aliases = class_like.type_aliases();
                if !aliases.is_empty() {
                    for (_, ty) in &mut tags {
                        *ty = crate::collector::expand_aliases_only(ty.clone(), aliases);
                    }
                }
                template_names.extend(
                    class_like
                        .template_params()
                        .iter()
                        .map(|tp| tp.name.to_string()),
                );
                template_params.extend(class_like.template_params().iter().cloned());
                if let Some(method_name) = current_method_name {
                    let method_name = crate::util::php_ident_lowercase(method_name);
                    if let Some(method) = class_like.own_methods().get(method_name.as_str()) {
                        template_names
                            .extend(method.template_params.iter().map(|tp| tp.name.to_string()));
                        template_params.extend(method.template_params.iter().cloned());
                    }
                }
            }
        } else if let Some(fqn) = current_function_fqn {
            if let Some(function) = self.cached_function(fqn) {
                if !function.type_aliases.is_empty() {
                    for (_, ty) in &mut tags {
                        *ty = crate::collector::expand_aliases_only(
                            ty.clone(),
                            &function.type_aliases,
                        );
                    }
                }
                template_names.extend(
                    function
                        .template_params
                        .iter()
                        .map(|tp| tp.name.to_string()),
                );
                template_params.extend(function.template_params.iter().cloned());
            }
        }
        tags.into_iter()
            .map(|(name, ty)| {
                let ty = match self_fqcn {
                    Some(fqcn) => crate::collector::fill_self_static_parent(ty, fqcn),
                    None => ty,
                };
                VarAnnotation {
                    name,
                    ty: return_type::resolve_union_for_file_with_templates(
                        ty,
                        self.db,
                        &self.file,
                        &template_names,
                        &template_params,
                        defining_entity,
                    ),
                }
            })
            .collect()
    }

    // -----------------------------------------------------------------------
    // Fixed-point loop widening (M12)
    // -----------------------------------------------------------------------

    /// Analyse a loop body to a fixed point, generalizing what has not converged after 3 passes.
    ///
    /// * `pre`   — context *before* the loop (used as the merge base)
    /// * `entry` — context on first iteration entry (may be narrowed / seeded)
    /// * `body`  — closure that analyses one loop iteration, receives `&mut Self`
    ///   and `&mut FlowState` for the current iteration context
    /// * `loop_guaranteed` — whether the loop is guaranteed to execute at least once
    /// * `is_infinite` — whether the loop condition is always-true (while(true)/for(;;)),
    ///   meaning normal loop exit is unreachable and only break paths matter
    ///
    /// Returns the post-loop context that merges:
    ///   - the stable widened context after normal loop exit
    ///   - any contexts captured at `break` statements
    #[allow(clippy::too_many_arguments)]
    fn analyze_loop_widened<F>(
        &mut self,
        loop_key: usize,
        pre: &FlowState,
        entry: FlowState,
        mut body: F,
        loop_guaranteed: bool,
        is_infinite: bool,
        exit_condition: Option<&Expr>,
        repeats_first_pass: Option<RepeatsFirstPass<'_>>,
    ) -> FlowState
    where
        F: FnMut(&mut Self, &mut FlowState),
    {
        const MAX_ITERS: usize = 3;
        // Then one pass on the generalized state and a last one on `mixed`.
        const PASS_LIMIT: usize = MAX_ITERS + 2;

        // Push a fresh break-context bucket for this loop level
        self.break_ctx_stack.push(Vec::new());
        self.continue_ctx_stack.push(Vec::new());
        self.loop_kind_stack.push(true);
        // Later passes can lose first-iteration state, so the first pass's exits join the final pass's.
        let exit_marks = self.loop_exit_marks();
        let mut first_pass_exits = None;

        let mut current = entry;
        current.inside_loop = true;
        // A guaranteed loop's `current` holds only post-iteration states, but
        // every pass must still see the first iteration's entry.
        let first_entry = loop_guaranteed.then(|| current.clone());
        let entry_vars = current.vars.clone();
        let mut widened = Widened::default();
        if let Some((seed, seed_widened)) = self.loop_seeds.get(&loop_key) {
            seed_loop_entry(&mut current, seed);
            widened = seed_widened.clone();
            widened.reapply(&loops::VarTypes::default(), &mut current);
        }

        let mut back_edge_pass_done = false;
        for iter_idx in 0..PASS_LIMIT {
            crate::indexing::unwind_if_cancelled();
            if iter_idx == 1 {
                first_pass_exits = Some(self.split_loop_exits(&exit_marks));
            } else if iter_idx > 1 {
                self.truncate_loop_exits(exit_marks.clone());
            }
            let prev_vars = current.vars.clone();

            // `body` runs the real statement analyzer, which emits diagnostics
            // directly into the shared issue buffer — not a scratch copy. Only
            // the FINAL, stabilized pass reflects a realistic "any iteration"
            // type state; earlier passes see overly-narrow entry
            // approximations (e.g. a loop counter still at 0 or 1, a toggled
            // bool still `true`) and can flag things that are only true on
            // that unstabilized pass — an `if ($first)` toggle read as always
            // true, or a comparison against a value the loop variable hasn't
            // widened to yet read as always false. Mark the buffer here and
            // roll back below if this pass turns out not to be the last one.
            let issues_mark = self.issues.issue_count();

            let mut iter = match &first_entry {
                Some(first) if iter_idx > 0 => {
                    FlowState::merge_branches(first, current.clone(), None)
                }
                _ => current.clone(),
            };
            // `next` below is built from `pre.clone()` (merge_branches' else-path
            // default), which resets `inside_loop` to whatever it was *before*
            // this loop — so `current = next` loses it again after pass 1
            // unless it's restored on every pass, not just the first.
            iter.inside_loop = true;
            body(self, &mut iter);

            // A `continue` skips the rest of this iteration but it remains a
            // valid entry to a later iteration. Include its state in the
            // fixed-point input now, rather than only when constructing the
            // post-loop result. Otherwise a later pass can retain only the
            // false edge of `if ($condition) { continue; }` and incorrectly
            // mark following body code unreachable.
            let continue_ctxs = self.continue_ctx_stack.last().cloned().unwrap_or_default();
            for continue_ctx in continue_ctxs {
                iter = FlowState::merge_branches(&current, iter, Some(continue_ctx));
                iter.inside_loop = true;
            }

            // A guaranteed loop has no zero-iteration exit path.  Merging its
            // first body pass with `pre` would resurrect every pre-loop
            // type/refinement and pending write: `do { $x = new X; }
            // while (...)` would leave `$x` nullable, and a write consumed in
            // the body would be reported unused after the loop.  Start from the
            // first completed iteration instead.  Subsequent passes merge the
            // already-valid post-body state with one more iteration, accounting
            // for any number of executions without inventing a zeroth one.
            let mut next = if loop_guaranteed {
                if iter_idx == 0 {
                    iter.clone()
                } else {
                    FlowState::merge_branches(&current, iter.clone(), None)
                }
            } else {
                FlowState::merge_branches(pre, iter.clone(), None)
            };

            // `merge_branches` above uses pre.clone() as the "loop never ran"
            // path, which reintroduces pre-loop pending writes the body
            // consumed. Drop exactly those; a pre-loop write the body only
            // overwrote or never read stays pending. (`read_vars` is not
            // usable here: it also holds reads from earlier outer iterations.)
            for (name, pre_locs) in pre.last_write_locs.iter() {
                if let Some(locs) =
                    std::sync::Arc::make_mut(&mut next.last_write_locs).get_mut(name)
                {
                    locs.retain(|l| {
                        !(pre_locs.contains(l) && iter.consumed_write_locs.contains(&(*name, *l)))
                    });
                    if locs.is_empty() {
                        std::sync::Arc::make_mut(&mut next.last_write_locs).remove(name);
                    }
                }
            }

            widened.reapply(&prev_vars, &mut next);
            // An array nesting deeper on every pass (`$s = [$s]`) never converges on its own.
            if iter_idx > 0 {
                widened.widen_deepening(&prev_vars, &mut next);
            }

            let last_pass = iter_idx + 1 == PASS_LIMIT;
            if vars_stabilized(&prev_vars, &next.vars) {
                // A write left pending at the end of the body reaches the next
                // iteration's reads, but only a pass entered with it pending
                // can consume it. Types converge too early to provide one.
                if !back_edge_pass_done && !last_pass && has_back_edge_read(&iter, &current) {
                    back_edge_pass_done = true;
                    self.issues.truncate_to(issues_mark);
                    current = next;
                    continue;
                }
                current = next;
                break;
            }
            // A second pass that can't observe how its entry differs from the
            // first's would repeat it exactly, so the first pass is the fixed point.
            if iter_idx == 0 && repeats_first_pass.is_some_and(|repeats| repeats(&current, &next)) {
                current = next;
                break;
            }
            if last_pass {
                current = next;
                break;
            }
            // Not converged within `MAX_ITERS`: generalize what still changes, then fall back to `mixed`.
            if iter_idx + 1 >= MAX_ITERS {
                widened.widen_changed(&prev_vars, &mut next, iter_idx + 1 > MAX_ITERS);
            }
            // Not the fixed point yet, and (since the loop keeps going) not
            // the last pass either — this pass's diagnostics were computed
            // against a type state later passes will refine, so they're
            // provisional. Roll them back; a real issue at the same
            // condition will re-emit on a later pass if it's still real.
            self.issues.truncate_to(issues_mark);
            current = next;
        }

        if let Some(exits) = first_pass_exits {
            self.extend_loop_exits(exits);
        }

        let changed: loops::VarTypes = current
            .vars
            .iter()
            .filter(|(name, ty)| {
                entry_vars
                    .get(*name)
                    .is_some_and(|before| !Arc::ptr_eq(before, ty) && **before != ***ty)
            })
            .map(|(name, ty)| (*name, ty.clone()))
            .collect();
        self.loop_seeds.insert(loop_key, (changed, widened.clone()));

        // For infinite loops (while(true)/for(;;)) the normal-exit path is unreachable;
        // only break statements can leave the loop. Marking current as diverging causes
        // merge_branches below to use the break context directly, so variables assigned
        // before every break are treated as definitely-assigned after the loop.
        if is_infinite {
            current.diverges = true;
        } else if let Some(cond) = exit_condition {
            // A non-break exit from a finite loop can only happen when the loop's
            // own condition evaluates false — apply that negated narrowing to
            // `current` (the "ran zero-or-more times, then condition failed" path)
            // BEFORE merging in the break contexts below, since a `break` exits
            // while the condition was still true (or mid-body) and must not be
            // narrowed by it.
            crate::narrowing::narrow_from_condition(cond, &mut current, false, self.db, &self.file);
        }

        // Pop break contexts and merge them into the post-loop result
        let break_ctxs = self.break_ctx_stack.pop().unwrap_or_default();
        let continue_ctxs = self.continue_ctx_stack.pop().unwrap_or_default();
        self.loop_kind_stack.pop();
        if !self.loop_kind_stack.contains(&true) {
            self.loop_seeds.clear();
        }
        let no_vars = loops::VarTypes::default();
        for mut bctx in break_ctxs {
            widened.reapply(&no_vars, &mut bctx);
            current = FlowState::merge_branches(pre, current, Some(bctx));
        }
        // A real-loop `continue` returns to the next iteration and can reach
        // the normal exit of a finite loop. It is not an exit from an infinite
        // loop, whose post-loop state remains unreachable unless a `break`
        // supplied one above.
        if !is_infinite {
            for mut cctx in continue_ctxs {
                widened.reapply(&no_vars, &mut cctx);
                current = FlowState::merge_branches(pre, current, Some(cctx));
            }
        }

        // Code after the loop is only "inside a loop" if an outer loop already
        // put it there — restore `pre`'s value rather than leaving the `true`
        // forced at loop entry.
        current.inside_loop = pre.inside_loop;

        current
    }
}

type LoopExits = (Vec<Vec<FlowState>>, Vec<Vec<FlowState>>);

/// Widens `entry`'s defined variables by a loop's earlier fixed point.
fn seed_loop_entry(entry: &mut FlowState, seed: &loops::VarTypes) {
    for (name, seeded) in seed {
        let Some(ty) = entry.vars.get(name) else {
            continue;
        };
        if Arc::ptr_eq(ty, seeded) || **ty == **seeded {
            continue;
        }
        let mut merged = (**ty).clone();
        let possibly_undefined = merged.possibly_undefined;
        merged.merge_with(seeded);
        merged.possibly_undefined = possibly_undefined;
        if merged != **ty {
            Arc::make_mut(&mut entry.vars)
                .insert(*name, mir_codebase::definitions::wrap_var_type(merged));
        }
    }
}

/// Whether the body ends with a pending write to a variable it also reads and
/// that the loop entry did not already hold pending.
fn has_back_edge_read(end_of_body: &FlowState, entry: &FlowState) -> bool {
    !end_of_body.diverges
        && end_of_body.last_write_locs.iter().any(|(name, locs)| {
            end_of_body.read_vars.contains(name)
                && locs.iter().any(|loc| {
                    !end_of_body.consumed_write_locs.contains(&(*name, *loc))
                        && !entry
                            .last_write_locs
                            .get(name)
                            .is_some_and(|entry_locs| entry_locs.contains(loc))
                })
        })
}

/// The loop-nesting level a `break`/`continue` statement targets. PHP only
/// accepts an integer-literal argument here (a non-literal is a compile
/// error), so any other shape (including `None`, i.e. bare `break;`) is
/// treated as the default level 1.
fn break_continue_level(level_expr: &Option<Box<Expr>>) -> usize {
    match level_expr.as_deref().map(|e| &e.kind) {
        Some(ExprKind::Int(n)) if *n >= 1 => *n as usize,
        _ => 1,
    }
}

/// Whether an `@mir-check $x is T` directive is satisfied by the inferred type.
///
/// The directive matches if the inferred type equals the expected type either
/// *exactly* or after [`widen_for_check`] widening. The exact arm lets fixtures
/// assert precise types the analyzer produces — integer ranges (`int<0, max>`),
/// literals — while the widened arm keeps the lenient default: writing
/// `@mir-check $x is int` still passes when `$x` infers to `int<0, max>` or a
/// literal. Widening is a one-directional relaxation, so this is strictly more
/// permissive than an exact-only check and never breaks an existing fixture.
pub(crate) fn mir_check_matches(expected: &Type, actual: &Type) -> bool {
    let expected_str = expected.to_string();
    expected_str == actual.to_string()
        || expected_str == widen_for_check(actual.clone()).to_string()
}

/// Widen literal types to their base scalar type. `TLiteralInt(42)` → `TInt`,
/// `TLiteralString("s")` → `TString`, etc. Used both for `@mir-check`
/// comparisons and to avoid carrying an over-narrow literal into a
/// substituted template binding.
pub(crate) fn widen_for_check(u: Type) -> Type {
    let mut out = Type::empty();
    for atomic in u.types {
        let widened = match atomic {
            Atomic::TLiteralInt(_) | Atomic::TIntRange { .. } => Atomic::TInt,
            Atomic::TLiteralString(_) => Atomic::TString,
            Atomic::TLiteralFloat(_, _) => Atomic::TFloat,
            other => other,
        };
        out.add_type(widened);
    }
    out
}

/// Whether a loop body's second pass, entered with the second state, would
/// repeat its first, entered with the first.
type RepeatsFirstPass<'a> = &'a dyn Fn(&FlowState, &FlowState) -> bool;

/// Whether `stmt` does anything when it runs: not a stray `;`, `?>` or whitespace between tags.
fn runs_code(stmt: &php_ast::owned::Stmt) -> bool {
    match &stmt.kind {
        StmtKind::Nop => false,
        StmtKind::InlineHtml(html) => !html.trim().is_empty(),
        _ => true,
    }
}
