use crate::ast_ext::ByteStringExt as _;
use crate::ast_ext::NameBareExt as _;
use std::sync::Arc;

use php_ast::ast::{AssignOp, BinaryOp};

use php_ast::owned::{
    DoWhileStmt, ExprKind, ForStmt, ForeachStmt, IfStmt, Stmt, SwitchStmt, TryCatchStmt, WhileStmt,
};

use mir_issues::{Issue, IssueKind, Location};
use mir_types::{Atomic, Name, Type};

use super::loops::infer_foreach_types_with_db;
use super::StatementsAnalyzer;
use crate::expr::extract_simple_var;
use crate::flow_state::FlowState;
use crate::narrowing::{established_guard, narrow_from_condition, promote_assignment_effects};
use crate::parser;

impl<'a> StatementsAnalyzer<'a> {
    pub(super) fn analyze_if_stmt(&mut self, if_stmt: &IfStmt, ctx: &mut FlowState) {
        let pre_ctx = ctx.clone();

        self.expr_analyzer(ctx).analyze(&if_stmt.condition, ctx);
        self.check_docblock_contradiction(&if_stmt.condition, ctx);
        crate::security::check_condition(&mut self.expr_analyzer(ctx), &if_stmt.condition, ctx);
        let pre_diverges = ctx.diverges;

        let mut then_ctx = ctx.branch();
        narrow_from_condition(&if_stmt.condition, &mut then_ctx, true, self.db, &self.file);
        let then_unreachable_from_narrowing = then_ctx.diverges;
        // A guard holds again only if the branch it skips leaves its variable alone: the then
        // guard needs an unwritten else branch, the else guard an unwritten then branch.
        // Sentinel entry: any write to the guard inside the branch drops it.
        let guard = established_guard(&if_stmt.condition, true);
        let else_guard = if_stmt
            .elseif_branches
            .is_empty()
            .then(|| established_guard(&if_stmt.condition, false))
            .flatten();
        let then_sentinel = guard.or(else_guard);
        if let Some(g) = then_sentinel {
            then_ctx.add_guarded_def(g.var, g);
        }
        if !then_ctx.diverges {
            self.analyze_stmt(&if_stmt.then_branch, &mut then_ctx);
            if then_ctx.diverges {
                crate::security::check_deny_list_match(
                    &mut self.expr_analyzer(ctx),
                    &if_stmt.condition,
                    ctx,
                );
            }
        } else if !pre_diverges {
            self.analyze_impossible_branch(&if_stmt.then_branch, ctx);
        }
        let then_unwritten = then_sentinel.is_some_and(|g| then_ctx.has_guarded_def(g.var, g));
        if let Some(g) = then_sentinel {
            then_ctx.drop_guarded_def(g.var);
        }
        then_ctx.record_flag_guarded_defs(&pre_ctx, &[&pre_ctx]);

        // Chained "every condition seen so far evaluated false" state, threaded
        // through the whole elseif ladder (and reused below for the final
        // `else` branch) — reaching elseif N's condition means the primary
        // `if` AND every earlier elseif's condition already ran and were
        // falsy, so an assignment made in any of those conditions (`if ($a =
        // tryA()) {} elseif ($b = tryB()) {} elseif ($a || $b) {}`) must stay
        // visible, along with each earlier condition's narrowing.
        let mut running_ctx = ctx.branch();
        // For `if ($x = expr())`, on the false edge the assignment was evaluated
        // and found falsy — the write is consumed by the truthiness check. Remove
        // the pending-write entry so that using $x only in the true branch does
        // not trigger UnusedVariable.
        {
            let cond = match &if_stmt.condition.kind {
                ExprKind::Parenthesized(inner) => inner.as_ref(),
                _ => &if_stmt.condition,
            };
            if let ExprKind::Assign(a) = &cond.kind {
                if let Some(var_name) = extract_simple_var(&a.target) {
                    std::sync::Arc::make_mut(&mut running_ctx.last_write_locs)
                        .remove(&Name::from(var_name));
                }
            }
        }
        narrow_from_condition(
            &if_stmt.condition,
            &mut running_ctx,
            false,
            self.db,
            &self.file,
        );
        // Redundancy of the outer if condition depends only on its own narrowing, not elseifs.
        let else_unreachable_from_narrowing = running_ctx.diverges;

        let mut elseif_ctxs: Vec<FlowState> = vec![];
        for (idx, elseif) in if_stmt.elseif_branches.iter().enumerate() {
            let pre_elseif_diverges = running_ctx.diverges;
            let mut pre_elseif = running_ctx.clone();

            // Analyze the elseif condition's own expression BEFORE narrowing
            // from it (mirrors the primary `if`'s own condition analysis
            // order at the top of this function) — otherwise a sub-condition
            // narrowed by an earlier `&&` operand (e.g. `$x instanceof B &&
            // $x->value !== null`) gets re-checked against a context where
            // that very narrowing already applied, making a genuine
            // `!== null` check look like an always-true tautology.
            self.expr_analyzer(&pre_elseif)
                .analyze(&elseif.condition, &mut pre_elseif);
            crate::security::check_condition(
                &mut self.expr_analyzer(&pre_elseif),
                &elseif.condition,
                &pre_elseif,
            );

            let mut elseif_true_ctx = pre_elseif.clone();
            narrow_from_condition(
                &elseif.condition,
                &mut elseif_true_ctx,
                true,
                self.db,
                &self.file,
            );
            let mut elseif_false_ctx = pre_elseif.clone();
            narrow_from_condition(
                &elseif.condition,
                &mut elseif_false_ctx,
                false,
                self.db,
                &self.file,
            );
            if !pre_elseif_diverges && (elseif_true_ctx.diverges || elseif_false_ctx.diverges) {
                let then_dead = elseif_true_ctx.diverges;
                self.emit_redundant_condition(
                    elseif.condition.span,
                    !then_dead,
                    if then_dead {
                        Some("then branch")
                    } else if idx + 1 < if_stmt.elseif_branches.len()
                        || if_stmt.else_branch.is_some()
                    {
                        Some("else branch")
                    } else {
                        None
                    },
                );
            }

            let mut branch_ctx = elseif_true_ctx;
            if !branch_ctx.diverges {
                self.analyze_stmt(&elseif.body, &mut branch_ctx);
            } else if !pre_diverges {
                self.analyze_impossible_branch(&elseif.body, &pre_elseif);
            }
            elseif_ctxs.push(branch_ctx);

            // Reaching the NEXT elseif (or the final `else`) means this elseif's
            // own condition ran and was falsy — chain its false-narrowed (and
            // assignment-tracking) state forward instead of discarding it.
            running_ctx = elseif_false_ctx;
        }

        // In the else branch every condition (the primary `if` and all elseifs)
        // evaluated false — `running_ctx` already reflects exactly that,
        // chained through the loop above, including any assignments made in
        // an elseif's own condition.
        let mut else_ctx = running_ctx;
        let mut else_unwritten = true;
        if let Some(else_branch) = &if_stmt.else_branch {
            let sentinel = else_guard.or(guard);
            if let Some(g) = sentinel {
                else_ctx.add_guarded_def(g.var, g);
            }
            if !else_ctx.diverges {
                self.analyze_stmt(else_branch, &mut else_ctx);
            } else if !pre_diverges {
                self.analyze_impossible_branch(else_branch, ctx);
            }
            if let Some(g) = sentinel {
                else_unwritten = else_ctx.has_guarded_def(g.var, g);
                else_ctx.drop_guarded_def(g.var);
            }
        }
        let guard_unwritten = guard.is_some() && else_unwritten;
        if if_stmt.else_branch.is_some() && if_stmt.elseif_branches.is_empty() {
            else_ctx.record_flag_guarded_defs(&pre_ctx, &[&then_ctx]);
        }
        let else_guard_unwritten =
            else_guard.is_some() && if_stmt.else_branch.is_some() && then_unwritten;

        if !pre_diverges && (then_unreachable_from_narrowing || else_unreachable_from_narrowing) {
            self.emit_redundant_condition(
                if_stmt.condition.span,
                !then_unreachable_from_narrowing,
                if then_unreachable_from_narrowing {
                    Some("then branch")
                } else if !if_stmt.elseif_branches.is_empty() || if_stmt.else_branch.is_some() {
                    Some("else branch")
                } else {
                    None
                },
            );
        }

        // Once headers are sent the content type can't change, so the one set before then holds.
        if if_stmt.elseif_branches.is_empty() && is_headers_unsent_check(&if_stmt.condition) {
            else_ctx.non_html_response |= then_ctx.non_html_response;
        }

        // A variable only one branch of a plain if/else defines is defined where its condition holds again.
        let branch_guards = (if_stmt.elseif_branches.is_empty()
            && (guard_unwritten || else_guard_unwritten))
            .then(|| (then_ctx.clone(), else_ctx.clone()));
        *ctx = FlowState::merge_branches(&pre_ctx, then_ctx, Some(else_ctx));
        for ec in elseif_ctxs {
            *ctx = FlowState::merge_branches(&pre_ctx, ec, Some(ctx.clone()));
        }
        if let Some((then_ctx, else_ctx)) = branch_guards {
            if let Some(g) = guard.filter(|_| guard_unwritten) {
                record_guarded_defs(g, &then_ctx, ctx);
            }
            if let Some(g) = else_guard.filter(|_| else_guard_unwritten) {
                record_guarded_defs(g, &else_ctx, ctx);
            }
        }
    }

    /// Emit `RedundantCondition` for a condition whose type-narrowing proves
    /// it can only ever resolve one way.
    fn emit_redundant_condition(
        &mut self,
        span: php_ast::Span,
        always_true: bool,
        unreachable: Option<&str>,
    ) {
        let (line, line_end, col_start, col_end) = self.span_to_location(span);
        let location = Location {
            file: self.file.clone(),
            line,
            line_end,
            col_start,
            col_end: crate::diagnostics::clamp_col_end(line, line_end, col_start, col_end),
        };
        if self.issues.has_impossible_comparison_within(&location) {
            return;
        }
        self.issues.add(
            Issue::new(
                IssueKind::RedundantCondition {
                    always_true,
                    unreachable: unreachable.map(String::from),
                },
                location,
            )
            .with_snippet(parser::span_text(self.source, span).unwrap_or_default()),
        );
    }

    pub(super) fn analyze_while_stmt(&mut self, w: &WhileStmt, ctx: &mut FlowState) {
        let head_mark = self.issues.issue_count();
        self.expr_analyzer(ctx).analyze(&w.condition, ctx);
        self.check_docblock_contradiction(&w.condition, ctx);
        let head_end = self.issues.issue_count();
        let pre_diverges = ctx.diverges;
        let pre = ctx.clone();

        let mut entry = ctx.branch();
        narrow_from_condition(&w.condition, &mut entry, true, self.db, &self.file);
        // A condition narrowed to always-false makes the loop body dead code on
        // every entry — the same redundancy `if` reports when its then-branch
        // is unreachable. `while (true)` (the idiomatic infinite loop) is
        // exempted since it narrows the other way and is always intentional.
        if !pre_diverges && entry.diverges {
            self.emit_redundant_condition(w.condition.span, false, Some("loop body"));
        }

        // Constant verdicts on the pre-loop state are held back: if the body
        // changes the state, the head is judged on the merged state instead.
        let mut held_head_issues =
            self.issues
                .take_range(head_mark, head_end, IssueKind::is_constant_condition);

        // `while (1)` (and any other nonzero int literal) is just as much an
        // idiomatic infinite loop as `while (true)` — PHP truthiness treats
        // every nonzero int as true, only `0` is falsy.
        let is_infinite = is_always_true_literal(&w.condition);
        let full = self.mode == crate::body_analysis::AnalysisMode::Full;
        let condition = w.condition.clone();
        let mut passes = 0;
        let post = self.analyze_loop_widened(
            std::ptr::from_ref(w) as usize,
            &pre,
            entry,
            |sa, iter| {
                passes += 1;
                if passes > 1 {
                    // `iter` is the merged head state (not yet narrowed).
                    let mark = sa.issues.issue_count();
                    let mut head = iter.clone();
                    sa.expr_analyzer(&head).analyze(&condition, &mut head);
                    sa.issues
                        .take_since(mark, |kind| !kind.is_constant_condition());
                }
                // Re-apply condition narrowing at the start of each iteration so
                // variables introduced by assignments in the condition (e.g.
                // `while ($line = fgets($r))`) remain definitely-assigned in the body
                // even after loop-widening merges demote them to possibly-assigned.
                narrow_from_condition(&condition, iter, true, sa.db, &sa.file);
                sa.analyze_stmt(&w.body, iter);
                // The back-edge state is only one of the head's inputs, so a
                // constant verdict here would ignore the loop-entry type.
                let mark = sa.issues.issue_count();
                sa.expr_analyzer(iter).analyze(&w.condition, iter);
                sa.issues.take_since(mark, IssueKind::is_constant_condition);
            },
            is_infinite,
            is_infinite,
            Some(&w.condition),
            // Each pass re-judges the head and its held diagnostics, which only
            // full analysis reports; inference can stop at the first pass.
            (!full).then_some(&|first: &FlowState, second: &FlowState| {
                first.differing_vars(second, false).is_some_and(|changed| {
                    super::loops::body_overwrites_first(&w.body, &[&w.condition], &changed, &[])
                })
            }),
        );
        if passes == 1 {
            for issue in held_head_issues.drain(..) {
                self.issues.add(issue);
            }
        }
        *ctx = post;
    }

    pub(super) fn analyze_dowhile_stmt(&mut self, dw: &DoWhileStmt, ctx: &mut FlowState) {
        let pre = ctx.clone();
        let entry = ctx.branch();
        // Do-while always executes at least once (body before condition check)
        let mut first_pass = true;
        let post = self.analyze_loop_widened(
            std::ptr::from_ref(dw) as usize,
            &pre,
            entry,
            |sa, iter| {
                // Re-apply condition narrowing at the start of every iteration
                // AFTER the first, mirroring `analyze_while_stmt`: re-entering the
                // body means the PREVIOUS iteration's condition check was true,
                // and `analyze_loop_widened`'s fixed-point merge discards
                // narrowing between passes unless re-injected here. The very
                // first pass must NOT narrow — the body runs unconditionally
                // before the condition is ever checked, so treating it as
                // already-proven-true here would wrongly flag the body
                // unreachable when the condition is provably always-false.
                // Later passes see initial ∪ narrow(back-edge).
                if !first_pass {
                    super::loops::narrow_back_edge_keeping_initial(iter, &pre, |s| {
                        narrow_from_condition(&dw.condition, s, true, sa.db, &sa.file);
                    });
                }
                first_pass = false;
                sa.analyze_stmt(&dw.body, iter);
                sa.expr_analyzer(iter).analyze(&dw.condition, iter);
                sa.check_docblock_contradiction(&dw.condition, iter);
            },
            true,
            is_always_true_literal(&dw.condition),
            Some(&dw.condition),
            None,
        );
        *ctx = post;
    }

    pub(super) fn analyze_for_stmt(&mut self, f: &ForStmt, ctx: &mut FlowState) {
        for init in f.init.iter() {
            self.expr_analyzer(ctx).analyze(init, ctx);
        }
        let pre_diverges = ctx.diverges;
        let pre = ctx.clone();
        let mut entry = ctx.branch();
        // The pre-loop state ignores the update expression, so diagnostics from
        // this pass are dropped; the loop re-analyzes the condition on the widened state.
        let issues_mark = self.issues.issue_count();
        for cond in f.condition.iter() {
            self.expr_analyzer(&entry).analyze(cond, &mut entry);
        }
        self.issues.truncate_to(issues_mark);
        for cond in f.condition.iter() {
            self.check_docblock_contradiction(cond, &mut entry);
        }
        // Only the last comma-separated condition's truthiness controls the
        // loop (PHP evaluates the others and discards their value), so only
        // it is narrowed/checked for redundancy — same as `while`'s single
        // condition.
        if let Some(last_cond) = f.condition.last() {
            narrow_from_condition(last_cond, &mut entry, true, self.db, &self.file);
            if !pre_diverges && entry.diverges {
                self.emit_redundant_condition(last_cond.span, false, Some("loop body"));
            }
        }

        // Only the last condition decides whether the loop continues.
        let is_infinite = f.condition.last().is_none_or(is_always_true_literal);
        let enters = is_infinite || (!pre_diverges && first_check_holds(f));
        let full = self.mode == crate::body_analysis::AnalysisMode::Full;
        let head: Vec<&php_ast::owned::Expr> = f.condition.iter().collect();
        let mut post = self.analyze_loop_widened(
            std::ptr::from_ref(f) as usize,
            &pre,
            entry,
            |sa, iter| {
                // Widening demotes variables assigned in a condition, which always runs
                // before the body and the update.
                for cond in f.condition.iter() {
                    promote_assignment_effects(cond, iter, sa.db, &sa.file);
                }
                sa.analyze_stmt(&f.body, iter);
                // The update only runs once the condition held, e.g. `$c = $c->getPrevious()`
                // after `$c !== null`.
                if let Some(last_cond) = f.condition.last() {
                    narrow_from_condition(last_cond, iter, true, sa.db, &sa.file);
                }
                for update in f.update.iter() {
                    sa.expr_analyzer(iter).analyze(update, iter);
                }
                for cond in f.condition.iter() {
                    sa.expr_analyzer(iter).analyze(cond, iter);
                }
            },
            enters,
            is_infinite,
            f.condition.last(),
            (!full).then_some(&|first: &FlowState, second: &FlowState| {
                first.differing_vars(second, false).is_some_and(|changed| {
                    super::loops::body_overwrites_first(&f.body, &head, &changed, &[])
                })
            }),
        );
        // Every exit path evaluated the condition at least once.
        for cond in f.condition.iter() {
            promote_assignment_effects(cond, &mut post, self.db, &self.file);
        }
        *ctx = post;
    }

    /// `foreach` resumes a generator with null, which a non-nullable send type rules out.
    fn check_generator_send_type(&mut self, iterable: &Type, span: php_ast::Span, ctx: &FlowState) {
        for atomic in &iterable.types {
            let Atomic::TNamedObject { fqcn, type_params } = atomic else {
                continue;
            };
            let Some(send) = type_params.get(2) else {
                continue;
            };
            let accepts_null = send.is_mixed()
                || send.types.is_empty()
                || send.contains(|t| {
                    matches!(
                        t,
                        Atomic::TNull
                            | Atomic::TVoid
                            | Atomic::TNever
                            | Atomic::TTemplateParam { .. }
                    )
                });
            if accepts_null
                || !fqcn
                    .trim_start_matches('\\')
                    .eq_ignore_ascii_case("Generator")
            {
                continue;
            }
            self.expr_analyzer(ctx).emit(
                IssueKind::InvalidGeneratorIteration {
                    ty: atomic.to_string(),
                    send: send.to_string(),
                },
                mir_issues::Severity::Info,
                span,
            );
        }
    }

    pub(super) fn analyze_foreach_stmt(
        &mut self,
        fe: &ForeachStmt,
        stmt: &php_ast::owned::Stmt,
        ctx: &mut FlowState,
    ) {
        // Taint check before the expression is analyzed further below —
        // `expr_taint` only needs the iterable expression + current
        // taint state, same timing as an assignment's RHS taint check.
        let iterable_taint = crate::taint::expr_taint(&fe.expr, ctx, self.db, &self.file)
            | crate::taint::iterator_value_taint(&fe.expr, ctx, self.db, &self.file);
        let iterable_parts = crate::taint::param_parts(&fe.expr, ctx, self.db, &self.file);
        let iterable_trail = (!iterable_taint.concrete().is_empty()).then(|| {
            crate::taint::taint_trail(
                &fe.expr,
                iterable_taint.concrete(),
                ctx,
                self.db,
                &self.file,
                self.source,
            )
        });
        let arr_ty = self.expr_analyzer(ctx).analyze(&fe.expr, ctx);
        if arr_ty.types.iter().any(|a| {
            a.named_object_fqcn()
                .is_some_and(|f| !crate::db::extends_or_implements(self.db, f, "Traversable"))
        }) {
            self.expr_analyzer(ctx)
                .record_wholesale_property_read(&arr_ty, fe.expr.span);
        }
        self.check_generator_send_type(&arr_ty, fe.expr.span, ctx);
        let (key_ty, mut value_ty) = infer_foreach_types_with_db(self.db, &arr_ty);

        if let Some(vname) = extract_simple_var(&fe.value) {
            let doc = crate::parser::find_preceding_docblock(self.source, stmt.span.start);
            let annotations = self.extract_var_annotations_from(
                doc,
                ctx.self_fqcn.as_deref(),
                ctx.template_method().map(|m| &**m),
                ctx.template_function().map(|f| &**f),
            );
            if let Some(ann) = annotations
                .into_iter()
                .find(|a| a.name.as_deref() == Some(vname))
            {
                value_ty = ann.ty;
            }
        }

        let pre = ctx.clone();
        let mut entry = ctx.branch();
        let key_taint = crate::taint::param_key_labels(
            &fe.expr,
            crate::taint::iteration_key_taint(&fe.expr, iterable_taint, ctx, self.db, &self.file),
            ctx,
        );
        // An array's keys are ints or strings, unlike a Traversable's.
        let key_is_plain = !arr_ty.types.is_empty() && arr_ty.types.iter().all(Atomic::is_array);
        let from_request = crate::security::is_request_input(&fe.expr, ctx, self.db);

        if let Some(key_expr) = &fe.key {
            if let Some(var_name) = extract_simple_var(key_expr) {
                entry.set_var(var_name, key_ty.clone());
                // `foreach ($_GET as $k => $v)`: the key is attacker-controlled
                // exactly as much as the value (a reflected-XSS vector via GET
                // param NAMES).
                entry.clear_prop_taints(var_name);
                entry.taint_var(var_name, key_taint);
                if key_is_plain {
                    entry.mark_plain(var_name);
                }
                if from_request {
                    entry.mark_value_origin(var_name, crate::flow_state::ValueOrigin::RequestInput);
                }
                // Emit ResolvedSymbol for key variable at binding position
                self.record_symbol_for_var(key_expr.span, var_name, key_ty.clone());
            }
        }
        let value_var = extract_simple_var(&fe.value);
        let value_is_by_ref = value_var.is_some() && fe.by_ref;
        let value_literals = (!value_is_by_ref)
            .then(
                || match crate::expr::assignment::literal_list_values(&fe.expr, ctx) {
                    Some(values) => Some(crate::flow_state::LiteralValues::One(values)),
                    None => crate::frameworks::drupal::lists_child_keys(
                        &fe.expr, ctx, self.db, &self.file,
                    )
                    .then_some(crate::flow_state::LiteralValues::ChildKey),
                },
            )
            .flatten();
        // Writes through a by-reference value change the iterated array too.
        let value_parts = if value_is_by_ref {
            crate::taint::Taint::NONE
        } else {
            iterable_parts
        };
        if value_is_by_ref {
            // `foreach ($this->items as &$v)` mutates that property's
            // contents in place, exactly as much as a by-ref call argument
            // (`sort($this->items)`) does — but the iterable expression was
            // never routed through the same purity/immutability/readonly
            // check that call-argument path already gets.
            self.expr_analyzer(&entry)
                .check_byref_arg_purity(&fe.expr, &entry, fe.expr.span);
        }
        if let Some(vname) = value_var {
            let intentionally_unused = is_intentionally_unused_foreach_value(vname, &fe.body);
            if value_is_by_ref {
                entry.unbind_ref(vname);
            }
            entry.set_var(vname, value_ty.clone());
            entry.clear_prop_taints(vname);
            entry.taint_var_with_parts(vname, iterable_taint, value_parts);
            inherit_class_taints(&mut entry, &fe.expr, vname, iterable_taint);
            if let Some(literal) = &value_literals {
                std::sync::Arc::make_mut(&mut entry.literal_values)
                    .insert(Name::from(vname), literal.clone());
            }
            if let Some(trail) = &iterable_trail {
                std::sync::Arc::make_mut(&mut entry.taint_trails).insert(
                    Name::from(vname),
                    crate::taint::extend_trail(trail.clone(), &fe.value, self.source),
                );
            }
            if value_is_by_ref {
                if let ExprKind::Variable(array) = &fe.expr.kind {
                    entry.bind_element_ref(vname, array, None);
                }
                // By-reference iteration: writes to this variable always mutate
                // the source array through the reference, so they are never dead.
                entry.foreach_byref_var_names.insert(Name::from(vname));
            } else if !intentionally_unused {
                entry.foreach_value_var_names.insert(Name::from(vname));
            }
            let (line, line_end, col_start, col_end) = self.span_to_location(fe.value.span);
            // Recording the header write is what triggers UnusedForeachValue
            // when the value is never read in the body.
            if !intentionally_unused {
                entry.record_write(vname, line, col_start, line_end, col_end);
            }
            // Emit ResolvedSymbol for value variable at binding position
            self.record_symbol_for_var(fe.value.span, vname, value_ty.clone());
            if !entry.summarizing_taint {
                let key = Name::from(vname);
                if value_ty.is_mixed() {
                    let ea = self.expr_analyzer(&entry);
                    let reason =
                        crate::taint::untyped_element_reason(&ea, &fe.expr, &arr_ty, &entry);
                    self.untyped_origins.insert(key, reason);
                } else {
                    self.untyped_origins.remove(&key);
                }
            }
            if value_ty.is_mixed_not_template() {
                self.issues.add(
                    Issue::new(
                        IssueKind::MixedAssignment {
                            var: vname.to_owned(),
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
                    )
                    .with_snippet(
                        parser::span_text(self.source, fe.value.span).unwrap_or_default(),
                    ),
                );
            }
        } else {
            self.expr_analyzer(&entry).assign_to_target(
                &fe.value,
                value_ty.clone(),
                &mut entry,
                fe.value.span,
            );
            // `foreach ($tainted as [$a, $b])`: `assign_to_target` has no
            // taint-marking of its own, so a destructured value target
            // (unlike a plain variable, handled above) silently dropped
            // taint entirely — reuse the same helper `analyze_assign`'s
            // `Array` target arm already calls for a plain destructuring
            // assignment.
            crate::expr::assignment::taint_destructured_targets(
                &fe.value,
                &mut entry,
                iterable_taint,
                value_parts,
            );
        }

        let loop_guaranteed = super::loops::loop_guaranteed_to_execute(&arr_ty);
        // A second pass can change which writes are dead, which only full analysis reports.
        let unused_tracking = self.mode == crate::body_analysis::AnalysisMode::Full;
        // The key and value variables each iteration assigns before the body runs.
        let seeded: Vec<mir_types::Name> = fe
            .key
            .as_ref()
            .and_then(|key| extract_simple_var(key))
            .into_iter()
            .chain(value_var)
            .map(|name| mir_types::Name::from(name.trim_start_matches('$')))
            .collect();
        let mut post = self.analyze_loop_widened(
            std::ptr::from_ref(fe) as usize,
            &pre,
            entry,
            |sa, iter| {
                if let Some(key_expr) = &fe.key {
                    if let Some(var_name) = extract_simple_var(key_expr) {
                        iter.set_var(var_name, key_ty.clone());
                        iter.clear_prop_taints(var_name);
                        iter.taint_var(var_name, key_taint);
                        if key_is_plain {
                            iter.mark_plain(var_name);
                        }
                        if from_request {
                            iter.mark_value_origin(
                                var_name,
                                crate::flow_state::ValueOrigin::RequestInput,
                            );
                        }
                    }
                }
                if let Some(vname) = value_var {
                    if fe.by_ref {
                        iter.unbind_ref(vname);
                    }
                    iter.set_var(vname, value_ty.clone());
                    iter.clear_prop_taints(vname);
                    iter.taint_var_with_parts(vname, iterable_taint, value_parts);
                    inherit_class_taints(iter, &fe.expr, vname, iterable_taint);
                    if let Some(literal) = &value_literals {
                        std::sync::Arc::make_mut(&mut iter.literal_values)
                            .insert(Name::from(vname), literal.clone());
                    }
                    if let (true, ExprKind::Variable(array)) = (fe.by_ref, &fe.expr.kind) {
                        iter.bind_element_ref(vname, array, None);
                    }
                } else {
                    sa.expr_analyzer(iter).assign_to_target(
                        &fe.value,
                        value_ty.clone(),
                        iter,
                        fe.value.span,
                    );
                    crate::expr::assignment::taint_destructured_targets(
                        &fe.value,
                        iter,
                        iterable_taint,
                        value_parts,
                    );
                }
                sa.analyze_stmt(&fe.body, iter);
            },
            loop_guaranteed,
            false,
            None,
            Some(&|first: &FlowState, second: &FlowState| {
                first
                    .differing_vars(second, unused_tracking)
                    .is_some_and(|changed| {
                        super::loops::body_overwrites_first(&fe.body, &[], &changed, &seeded)
                    })
            }),
        );
        // A guaranteed foreach has no zero-iteration type path, so the loop
        // widening above correctly drops pre-loop types. Keep pre-loop writes
        // that the body overwrote pending for unused-variable tracking,
        // however: a later read of the variable is still a use of that
        // variable, and must not turn its initialization into an
        // `UnusedVariable` diagnostic. This deliberately keeps dead-write
        // reporting conservative across a foreach boundary while preserving
        // the stronger post-loop type.
        if loop_guaranteed {
            let resurrected_pre_writes: Vec<_> = post
                .dead_writes
                .iter()
                .copied()
                .filter(|(name, line, col_start, line_end, col_end)| {
                    pre.last_write_locs.get(name).is_some_and(|locs| {
                        locs.contains(&(*line, *col_start, *line_end, *col_end))
                    })
                })
                .collect();
            std::sync::Arc::make_mut(&mut post.dead_writes)
                .retain(|write| !resurrected_pre_writes.contains(write));
            for (name, line, col_start, line_end, col_end) in resurrected_pre_writes {
                let loc = (line, col_start, line_end, col_end);
                let writes = std::sync::Arc::make_mut(&mut post.last_write_locs)
                    .entry(name)
                    .or_default();
                if !writes.contains(&loc) {
                    writes.push(loc);
                }
            }
        }
        if let (true, Some(vname), Some(arr_name)) =
            (value_is_by_ref, value_var, extract_simple_var(&fe.expr))
        {
            let mut written = post.get_var(vname);
            written.possibly_undefined = false;
            let arr_now = post.get_var(arr_name);
            if let Some(rewritten) = with_element_type(&arr_now, &written) {
                post.set_var(arr_name, rewritten);
            }
        }
        if let (false, Some(arr_name), Some(key)) = (
            fe.by_ref,
            extract_simple_var(&fe.expr),
            fe.key.as_ref().and_then(extract_simple_var),
        ) {
            // Summary labels also carry key slots that resetting the taint would drop.
            let unlabelled = post.var_taint(arr_name).labels().is_empty();
            if let Some(value) =
                overwritten_element_value(&fe.body, arr_name, key).filter(|_| unlabelled)
            {
                let key_names = post.key_names_taint(arr_name);
                let taint = crate::taint::expr_taint(value, &post, self.db, &self.file);
                post.set_var_taint(arr_name, taint);
                post.set_key_names(arr_name, key_names);
            }
        }
        *ctx = post;
    }

    /// Emit `ParadoxicalCondition` for `switch` cases whose literal value
    /// repeats an earlier case — the duplicate branch can never be reached
    /// because the first matching case wins. Only literal cases are compared,
    /// so dynamic `case $x:` arms are never flagged.
    fn check_duplicate_case_values(&mut self, sw: &SwitchStmt) {
        let values = sw.body.cases.iter().filter_map(|c| c.value.as_ref());
        for (span, value) in crate::expr::duplicate_literal_conditions(values) {
            let (line, line_end, col_start, col_end) = self.span_to_location(span);
            self.issues.add(
                Issue::new(
                    IssueKind::ParadoxicalCondition { value },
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
                .with_snippet(parser::span_text(self.source, span).unwrap_or_default()),
            );
        }
    }

    pub(super) fn analyze_switch_stmt(&mut self, sw: &SwitchStmt, ctx: &mut FlowState) {
        self.check_duplicate_case_values(sw);
        let subject_ty = self.expr_analyzer(ctx).analyze(&sw.expr, ctx);
        let subject_target =
            crate::narrowing::MatchSubject::extract(&sw.expr, ctx, self.db, &self.file);
        let switch_on_true = matches!(&sw.expr.kind, ExprKind::Bool(true));

        // `switch (gettype($x))`: a `case` whose string `gettype()` can never
        // return is dead code (e.g. `case "int"` — gettype returns "integer").
        if let Some(arg) = crate::contradiction::gettype_call_arg(&sw.expr) {
            let arg_ty = self.expr_analyzer(ctx).analyze(arg, ctx);
            let possible = crate::contradiction::gettype_possible_values(&arg_ty);
            for case in sw.body.cases.iter() {
                let Some(val) = &case.value else { continue };
                let ExprKind::String(s) = &val.kind else {
                    continue;
                };
                let s = s.as_str();
                let reason = if !crate::contradiction::gettype_is_valid(s) {
                    let hint = crate::contradiction::gettype_suggestion(s)
                        .map(|h| format!(" (did you mean \"{h}\"?)"))
                        .unwrap_or_default();
                    Some(format!("gettype() never returns \"{s}\"{hint}"))
                } else if possible
                    .as_ref()
                    .is_some_and(|poss| poss.iter().all(|p| *p != s))
                {
                    Some(format!("gettype() of {arg_ty} never returns \"{s}\""))
                } else {
                    None
                };
                if let Some(reason) = reason {
                    let (line, line_end, col_start, col_end) = self.span_to_location(val.span);
                    self.issues.add(
                        Issue::new(
                            IssueKind::UnevaluatedCode { reason },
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
                        .with_snippet(parser::span_text(self.source, val.span).unwrap_or_default()),
                    );
                }
            }
        }

        let pre_ctx = ctx.clone();
        self.break_ctx_stack.push(Vec::new());
        self.continue_ctx_stack.push(Vec::new());
        self.loop_kind_stack.push(false);

        let has_default = sw.body.cases.iter().any(|c| c.value.is_none());
        // `switch` compares loosely: any truthy value enters `case true`, not just `true`.
        let true_label_narrows = subject_ty.types.iter().all(|t| {
            matches!(
                t,
                Atomic::TBool | Atomic::TTrue | Atomic::TFalse | Atomic::TNull
            )
        });

        let mut case_results: Vec<FlowState> = Vec::new();
        // Case labels immediately preceding this one whose bodies were empty
        // — a `case` with a non-empty body executes whenever ANY of those
        // fell-through conditions matched too, OR semantics, not just this
        // case's own. Accumulated here and reset once a body actually runs.
        let mut pending_conditions: Vec<&php_ast::owned::Expr> = Vec::new();
        // The previous body can run on into this one, so the labels alone don't say what the subject is.
        let mut entered_by_fallthrough = false;
        let mut fallthrough_in: Option<FlowState> = None;
        for case in sw.body.cases.iter() {
            let mut case_ctx = pre_ctx.branch();
            if let Some(val) = &case.value {
                pending_conditions.push(val);
                if switch_on_true {
                    narrow_from_condition(val, &mut case_ctx, true, self.db, &self.file);
                } else if let Some(cond) =
                    introspection_case_condition(&sw.expr, &pending_conditions)
                {
                    let mut narrowed = case_ctx.clone();
                    narrow_from_condition(&cond, &mut narrowed, true, self.db, &self.file);
                    // An impossible label is reported as such, not as unreachable code.
                    if !narrowed.diverges {
                        case_ctx = narrowed;
                    }
                } else if let Some(target) = &subject_target {
                    let narrow_ty = match &val.kind {
                        ExprKind::Int(n) => Some(Type::single(Atomic::TLiteralInt(*n))),
                        ExprKind::String(s) => Some(Type::single(Atomic::TLiteralString(
                            Arc::from(&*s.to_text()),
                        ))),
                        ExprKind::Bool(true) if !true_label_narrows => None,
                        ExprKind::Bool(b) => Some(Type::single(if *b {
                            Atomic::TTrue
                        } else {
                            Atomic::TFalse
                        })),
                        ExprKind::Null => Some(Type::single(Atomic::TNull)),
                        _ => None,
                    };
                    if let Some(ref narrowed) = narrow_ty {
                        if !subject_ty.is_mixed() && narrowed.intersect_with(&subject_ty).is_never()
                        {
                            let (line, line_end, col_start, col_end) =
                                self.span_to_location(val.span);
                            self.issues.add(
                                Issue::new(
                                    IssueKind::TypeDoesNotContainType {
                                        left: format!("{subject_ty}"),
                                        right: format!("{narrowed}"),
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
                                )
                                .with_snippet(
                                    parser::span_text(self.source, val.span).unwrap_or_default(),
                                ),
                            );
                        }
                        match target {
                            crate::narrowing::MatchSubject::Var(name) => {
                                case_ctx.set_var(name, narrowed.clone())
                            }
                            crate::narrowing::MatchSubject::Prop(obj, prop) => {
                                let current = crate::narrowing::resolve_prop_current_type(
                                    &case_ctx, obj, prop, self.db, &self.file,
                                );
                                crate::narrowing::apply_prop_narrowed(
                                    &mut case_ctx,
                                    obj,
                                    prop,
                                    current,
                                    narrowed.clone(),
                                    false,
                                );
                            }
                            crate::narrowing::MatchSubject::Static(fqcn, prop) => {
                                let current = crate::narrowing::resolve_static_prop_current_type(
                                    &case_ctx, fqcn, prop, self.db,
                                );
                                crate::narrowing::apply_prop_narrowed(
                                    &mut case_ctx,
                                    fqcn,
                                    prop,
                                    current,
                                    narrowed.clone(),
                                    false,
                                );
                            }
                            crate::narrowing::MatchSubject::ShapePath(base, path) => {
                                let current = crate::narrowing::resolve_shape_base_current_type(
                                    &mut case_ctx,
                                    base,
                                    self.db,
                                    &self.file,
                                );
                                if let Some(narrowed_base) =
                                    crate::narrowing::narrow_shape_path_to_asserted(
                                        &current, path, narrowed,
                                    )
                                {
                                    crate::narrowing::set_shape_base_narrowed(
                                        &mut case_ctx,
                                        base,
                                        current,
                                        narrowed_base,
                                    );
                                }
                            }
                        }
                    }
                }
                self.expr_analyzer(&case_ctx).analyze(val, &mut case_ctx);
            }

            let body_is_empty = case.body.is_empty();

            if !switch_on_true && !entered_by_fallthrough && !body_is_empty && case.value.is_some()
            {
                if let Some((guarded, safe)) =
                    crate::taint_guard::switch_guard(&sw.expr, &pending_conditions)
                {
                    case_ctx.apply_taint_guard(guarded, safe, self.db, &self.file);
                }
            }

            // A body reached via multiple fallen-through labels executes
            // under the UNION of their conditions, not just this case's own
            // — re-narrow from each condition's original (pre-case) type,
            // since `case_ctx` above was already narrowed by this case's
            // single condition alone.
            if !body_is_empty && pending_conditions.len() > 1 {
                if switch_on_true {
                    let mut union_ctx = pre_ctx.branch();
                    if let Some(vn) = crate::narrowing::narrow_instanceof_disjuncts(
                        &pending_conditions,
                        &mut union_ctx,
                        self.db,
                        &self.file,
                    ) {
                        case_ctx.set_var(vn, union_ctx.get_var(vn));
                    } else {
                        let mut union_ctx = pre_ctx.branch();
                        if let Some(vn) = crate::narrowing::narrow_type_fn_disjuncts(
                            &pending_conditions,
                            &mut union_ctx,
                            self.db,
                        ) {
                            case_ctx.set_var(vn, union_ctx.get_var(vn));
                        } else {
                            let mut union_ctx = pre_ctx.branch();
                            if let Some(vn) = crate::narrowing::narrow_mixed_disjuncts(
                                &pending_conditions,
                                &mut union_ctx,
                                self.db,
                                &self.file,
                            ) {
                                case_ctx.set_var(vn, union_ctx.get_var(vn));
                            } else {
                                let mut union_ctx = pre_ctx.branch();
                                let prop_result =
                                    crate::narrowing::narrow_prop_instanceof_disjuncts(
                                        &pending_conditions,
                                        &mut union_ctx,
                                        self.db,
                                        &self.file,
                                    )
                                    .or_else(|| {
                                        union_ctx = pre_ctx.branch();
                                        crate::narrowing::narrow_prop_type_fn_disjuncts(
                                            &pending_conditions,
                                            &mut union_ctx,
                                            self.db,
                                            &self.file,
                                        )
                                    })
                                    .or_else(|| {
                                        union_ctx = pre_ctx.branch();
                                        crate::narrowing::narrow_mixed_prop_disjuncts(
                                            &pending_conditions,
                                            &mut union_ctx,
                                            self.db,
                                            &self.file,
                                        )
                                    });
                                if let Some((obj, prop)) = prop_result {
                                    if let Some(refined) =
                                        union_ctx.get_prop_refined(&obj, &prop).cloned()
                                    {
                                        case_ctx.set_prop_refined(&obj, &prop, refined);
                                    }
                                    // The disjunct mergers also prove the receiver
                                    // non-null (see each merger's own doc comment for
                                    // the per-leaf-kind exclusions) — copy that fact
                                    // back too, not just the refined property, so it
                                    // survives into the fallthrough body.
                                    case_ctx.set_var(&obj, union_ctx.get_var(&obj));
                                } else {
                                    let mut union_ctx = pre_ctx.branch();
                                    let static_prop_result =
                                        crate::narrowing::narrow_static_prop_instanceof_disjuncts(
                                            &pending_conditions,
                                            &mut union_ctx,
                                            self.db,
                                            &self.file,
                                        )
                                        .or_else(|| {
                                            union_ctx = pre_ctx.branch();
                                            crate::narrowing::narrow_static_prop_type_fn_disjuncts(
                                                &pending_conditions,
                                                &mut union_ctx,
                                                self.db,
                                                &self.file,
                                            )
                                        })
                                        .or_else(|| {
                                            union_ctx = pre_ctx.branch();
                                            crate::narrowing::narrow_mixed_static_prop_disjuncts(
                                                &pending_conditions,
                                                &mut union_ctx,
                                                self.db,
                                                &self.file,
                                            )
                                        });
                                    // No receiver-var copy needed here: a static
                                    // property's "receiver" is the FQCN itself,
                                    // which is never null (unlike an instance
                                    // property's object receiver above).
                                    if let Some((fqcn, prop)) = static_prop_result {
                                        if let Some(refined) =
                                            union_ctx.get_prop_refined(&fqcn, &prop).cloned()
                                        {
                                            case_ctx.set_prop_refined(&fqcn, &prop, refined);
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else if let Some(target) = &subject_target {
                    let mut union_ty = Type::empty();
                    let all_literal = pending_conditions.iter().all(|cond| {
                        let atom = match &cond.kind {
                            ExprKind::Int(n) => Some(Atomic::TLiteralInt(*n)),
                            ExprKind::String(s) => {
                                Some(Atomic::TLiteralString(Arc::from(&*s.to_text())))
                            }
                            ExprKind::Bool(true) if !true_label_narrows => None,
                            ExprKind::Bool(b) => {
                                Some(if *b { Atomic::TTrue } else { Atomic::TFalse })
                            }
                            ExprKind::Null => Some(Atomic::TNull),
                            _ => None,
                        };
                        match atom {
                            Some(a) => {
                                union_ty.add_type(a);
                                true
                            }
                            None => false,
                        }
                    });
                    if all_literal && !union_ty.is_empty() {
                        match target {
                            crate::narrowing::MatchSubject::Var(name) => {
                                case_ctx.set_var(name, union_ty)
                            }
                            crate::narrowing::MatchSubject::Prop(obj, prop) => {
                                let current = crate::narrowing::resolve_prop_current_type(
                                    &case_ctx, obj, prop, self.db, &self.file,
                                );
                                crate::narrowing::apply_prop_narrowed(
                                    &mut case_ctx,
                                    obj,
                                    prop,
                                    current,
                                    union_ty,
                                    false,
                                );
                            }
                            crate::narrowing::MatchSubject::Static(fqcn, prop) => {
                                let current = crate::narrowing::resolve_static_prop_current_type(
                                    &case_ctx, fqcn, prop, self.db,
                                );
                                crate::narrowing::apply_prop_narrowed(
                                    &mut case_ctx,
                                    fqcn,
                                    prop,
                                    current,
                                    union_ty,
                                    false,
                                );
                            }
                            crate::narrowing::MatchSubject::ShapePath(base, path) => {
                                let current = crate::narrowing::resolve_shape_base_current_type(
                                    &mut case_ctx,
                                    base,
                                    self.db,
                                    &self.file,
                                );
                                if let Some(narrowed_base) =
                                    crate::narrowing::narrow_shape_path_to_asserted(
                                        &current, path, &union_ty,
                                    )
                                {
                                    crate::narrowing::set_shape_base_narrowed(
                                        &mut case_ctx,
                                        base,
                                        current,
                                        narrowed_base,
                                    );
                                }
                            }
                        }
                    }
                }
            }

            // The previous body runs on into this one without re-testing the subject.
            if !body_is_empty {
                if let Some(prev) = fallthrough_in.take() {
                    case_ctx = FlowState::merge_branches(&pre_ctx, case_ctx, Some(prev));
                }
            }
            self.analyze_stmts(&case.body, &mut case_ctx);
            if !body_is_empty {
                entered_by_fallthrough = !case_ctx.diverges;
                fallthrough_in = entered_by_fallthrough.then(|| case_ctx.clone());
                pending_conditions.clear();
            } else if case
                .value
                .as_ref()
                .is_none_or(|v| matches!(v.kind, ExprKind::Bool(true)) && !true_label_narrows)
            {
                // This label says nothing about the value, so the next body starts unnarrowed.
                entered_by_fallthrough = true;
                fallthrough_in = Some(pre_ctx.branch());
            }
            case_results.push(case_ctx);
        }

        let n = case_results.len();
        let mut effective_diverges = vec![false; n];
        for i in (0..n).rev() {
            if case_results[i].diverges {
                effective_diverges[i] = true;
            } else if i + 1 < n {
                effective_diverges[i] = effective_diverges[i + 1];
            }
        }

        let mut fallthrough_ctxs: Vec<FlowState> = Vec::new();
        // Collect reads from diverging case bodies so pre-switch writes they
        // consume are not falsely reported as dead (e.g. `$description` passed
        // to `new InputArgument(...)` in an all-return switch(true)).
        let mut diverging_reads: rustc_hash::FxHashSet<mir_types::Name> =
            rustc_hash::FxHashSet::default();
        let mut diverging_consumed: rustc_hash::FxHashSet<(mir_types::Name, (u32, u16, u32, u16))> =
            rustc_hash::FxHashSet::default();
        for (i, case_ctx) in case_results.into_iter().enumerate() {
            // An empty case only falls into the next one; it never leaves the switch.
            if i + 1 < n && sw.body.cases[i].body.is_empty() {
                continue;
            }
            if effective_diverges[i] {
                diverging_reads.extend(case_ctx.read_vars.iter().copied());
                diverging_consumed.extend(case_ctx.consumed_write_locs.iter().copied());
            } else {
                fallthrough_ctxs.push(case_ctx);
            }
        }

        let break_ctxs = self.break_ctx_stack.pop().unwrap_or_default();
        self.continue_ctx_stack.pop();
        self.loop_kind_stack.pop();

        // With a default arm, some arm ALWAYS runs — the "fell past every case"
        // path doesn't exist, so don't seed the merge with pre_ctx (it would
        // keep pre-switch pending writes alive that every arm overwrote).
        // A literal-union subject with a `case` for every value always enters one too.
        let always_enters = has_default
            || (!subject_ty.types.is_empty()
                && subject_ty.types.iter().all(|t| {
                    sw.body
                        .cases
                        .iter()
                        .filter_map(|c| c.value.as_ref())
                        .any(|v| match (t, &v.kind) {
                            (Atomic::TLiteralString(s), ExprKind::String(c)) => {
                                s.as_ref() == &*c.to_text()
                            }
                            (Atomic::TLiteralInt(n), ExprKind::Int(c)) => n == c,
                            _ => false,
                        })
                }));
        let mut merged: Option<FlowState> = if always_enters {
            None
        } else {
            Some(pre_ctx.clone())
        };

        for bctx in break_ctxs.into_iter().chain(fallthrough_ctxs) {
            merged = Some(match merged {
                Some(m) => FlowState::merge_branches(&pre_ctx, bctx, Some(m)),
                None => bctx,
            });
        }

        *ctx = merged.unwrap_or_else(|| {
            // has_default and every arm diverges: code after the switch is
            // unreachable.
            let mut m = pre_ctx.clone();
            m.diverges = true;
            m
        });
        // The first `case` label is always compared.
        if let Some(first) = sw.body.cases.iter().find_map(|c| c.value.as_ref()) {
            promote_assignment_effects(first, ctx, self.db, &self.file);
        }
        // Apply reads gathered from diverging case arms.
        std::sync::Arc::make_mut(&mut ctx.read_vars).extend(diverging_reads);
        std::sync::Arc::make_mut(&mut ctx.consumed_write_locs)
            .extend(diverging_consumed.iter().copied());
        {
            let consumed = &ctx.consumed_write_locs;
            std::sync::Arc::make_mut(&mut ctx.last_write_locs).retain(|name, locs| {
                locs.retain(|loc| !consumed.contains(&(*name, *loc)));
                !locs.is_empty()
            });
        }
    }

    pub(super) fn analyze_trycatch_stmt(&mut self, tc: &TryCatchStmt, ctx: &mut FlowState) {
        let pre_ctx = ctx.clone();
        let mut try_ctx = ctx.branch();
        // Resolve every catch clause's types up front (before analyzing the try
        // body) so a call inside the body that throws one of them isn't flagged
        // MissingThrowsDocblock — this try/catch already covers it. Extends
        // (rather than replaces) whatever was already locally caught, so
        // coverage from an enclosing try/catch still applies inside this one.
        if !tc.catches.is_empty() {
            let mut caught: Vec<Arc<str>> = try_ctx.locally_caught_throws.to_vec();
            for catch in tc.catches.iter() {
                for catch_ty in catch.types.iter() {
                    let resolved = crate::ast_ext::resolve_ast_name(catch_ty, self.db, &self.file);
                    caught.push(Arc::from(resolved.as_str()));
                }
            }
            try_ctx.locally_caught_throws = Arc::from(caught);
        }
        // An exception can leave the body after any statement, including a final
        // `return`/`throw`, so catch and finally see every intermediate state.
        let mut throw_points: Option<FlowState> = None;
        if tc.finally.is_some() {
            self.finally_return_stack.push(Vec::new());
        }
        self.thrown_messages.push(crate::taint::Taint::NONE);
        self.analyze_stmts_observed(&tc.body.stmts, &mut try_ctx, &mut |state| {
            let mut state = state.clone();
            state.diverges = false;
            throw_points = Some(match throw_points.take() {
                Some(acc) => FlowState::merge_branches(&pre_ctx, acc, Some(state)),
                None => state,
            });
        });
        let thrown_message = self.thrown_messages.pop().unwrap_or_default()
            | crate::taint::calls_thrown_message(&tc.body.stmts, &try_ctx, self.db, &self.file);
        // An uncaught exception reaches the enclosing `try`.
        if tc.catches.is_empty() {
            self.record_thrown_message(thrown_message, &pre_ctx);
        }
        let catch_base = match throw_points {
            Some(states) if tc.body.stmts.first().is_some_and(assigns_literal) => states,
            Some(states) => FlowState::merge_branches(&pre_ctx, states, None),
            None => pre_ctx.clone(),
        };

        let mut all_catches: Vec<FlowState> = vec![];
        // Resolved types caught by any EARLIER catch clause on this try — used to
        // detect a later clause that can never run because an earlier one already
        // catches the same (or a broader) type. Accumulated after each clause
        // finishes, not during, so a union catch type (`catch (A|B $e)`) doesn't
        // shadow itself.
        let mut seen_catch_types: Vec<Arc<str>> = Vec::new();
        for catch in tc.catches.iter() {
            let mut catch_ctx = catch_base.clone();
            // For dead-write tracking, the catch block starts from the pre-try state:
            // an exception can be thrown at any point in the try body, so we don't know
            // which writes from the try body were committed before the throw.
            // Inheriting try-body last_write_locs would cause false "dead write" reports
            // when a catch block re-assigns variables also written in the try body.
            catch_ctx.last_write_locs = pre_ctx.last_write_locs.clone();
            let mut this_clause_types: Vec<Arc<str>> = Vec::new();
            for catch_ty in catch.types.iter() {
                self.check_name_undefined_class(catch_ty);
                let resolved = crate::ast_ext::resolve_ast_name(catch_ty, self.db, &self.file);
                if !matches!(resolved.as_str(), "self" | "static" | "parent") {
                    let span = catch_ty.span;
                    let (line, col_start) = self.offset_to_line_col(span.start);
                    let (line_end, col_end) = self.offset_to_line_col(span.end);
                    if self.record_reference_locations {
                        self.db.record_reference_location(crate::db::RefLoc {
                            symbol_key: self.reference_key_cache.class(resolved.as_str()),
                            file: self.file.clone(),
                            line,
                            col_start,
                            col_end: crate::diagnostics::clamp_col_end(
                                line, line_end, col_start, col_end,
                            ),
                        });
                    }
                    if self.collect_symbols
                        || self.collect_navigation_facts
                        || self.collect_resolved_navigation_facts
                    {
                        self.record_symbol(
                            span,
                            crate::symbol::ReferenceKind::ClassReference(Arc::from(
                                resolved.as_str(),
                            )),
                            crate::symbol::class_token_type(&resolved),
                        );
                    }
                    if self.mode == crate::body_analysis::AnalysisMode::Full {
                        // Check if the caught type extends Throwable
                        if crate::db::class_exists(self.db, &resolved) {
                            let here = crate::db::Fqcn::from_str(self.db, resolved.as_str());
                            if let Some(class) = crate::db::find_class_like(self.db, here) {
                                if let Some((used, canonical_str)) = crate::fqcn_case_mismatch(
                                    &parser::name_to_string_owned(catch_ty),
                                    class.fqcn().as_ref(),
                                ) {
                                    let (line_end, col_end2) = self.offset_to_line_col(span.end);
                                    self.issues.add(Issue::new(
                                        IssueKind::WrongCaseClass {
                                            used,
                                            canonical: canonical_str,
                                        },
                                        Location {
                                            file: self.file.clone(),
                                            line,
                                            line_end,
                                            col_start,
                                            col_end: crate::diagnostics::clamp_col_end(
                                                line, line_end, col_start, col_end2,
                                            ),
                                        },
                                    ));
                                }
                            }
                            let is_throwable = resolved == "Throwable"
                                || crate::db::extends_or_implements(
                                    self.db,
                                    &resolved,
                                    "Throwable",
                                );
                            if !is_throwable && !crate::db::has_unknown_ancestor(self.db, &resolved)
                            {
                                let (line_end, col_end2) = self.offset_to_line_col(span.end);
                                self.issues.add(Issue::new(
                                    IssueKind::InvalidCatch {
                                        ty: resolved.clone(),
                                    },
                                    Location {
                                        file: self.file.clone(),
                                        line,
                                        line_end,
                                        col_start,
                                        col_end: crate::diagnostics::clamp_col_end(
                                            line, line_end, col_start, col_end2,
                                        ),
                                    },
                                ));
                            }
                            // A type identical to (or a subtype of) one already
                            // caught by an earlier clause on this try can never
                            // reach this clause — the earlier one always wins.
                            if let Some(shadow) = seen_catch_types.iter().find(|prev| {
                                resolved.eq_ignore_ascii_case(prev)
                                    || crate::db::extends_or_implements(self.db, &resolved, prev)
                            }) {
                                let (line_end, col_end2) = self.offset_to_line_col(span.end);
                                self.issues.add(Issue::new(
                                    IssueKind::UnreachableCatch {
                                        ty: resolved.clone(),
                                        shadowed_by: shadow.to_string(),
                                    },
                                    Location {
                                        file: self.file.clone(),
                                        line,
                                        line_end,
                                        col_start,
                                        col_end: crate::diagnostics::clamp_col_end(
                                            line, line_end, col_start, col_end2,
                                        ),
                                    },
                                ));
                            }
                            this_clause_types.push(Arc::from(resolved.as_str()));
                        }
                    }
                }
            }
            seen_catch_types.extend(this_clause_types);
            if let Some(var) = &catch.var {
                let exc_ty = if catch.types.is_empty() {
                    Type::single(Atomic::TObject)
                } else {
                    let mut u = Type::empty();
                    for catch_ty in catch.types.iter() {
                        let resolved =
                            crate::ast_ext::resolve_ast_name(catch_ty, self.db, &self.file);
                        u.add_type(Atomic::TNamedObject {
                            fqcn: resolved.into(),
                            type_params: mir_types::union::empty_type_params(),
                        });
                    }
                    u
                };
                let var_name = var.or_error().trim_start_matches('$');
                self.record_symbol_for_var(var.span, var_name, exc_ty.clone());
                catch_ctx.set_var(var_name, exc_ty);
                catch_ctx.clear_prop_taints(var_name);
                if !thrown_message.is_empty() {
                    catch_ctx.set_prop_taint(
                        var_name,
                        crate::taint::THROWABLE_MESSAGE,
                        thrown_message,
                    );
                }
                let (line, col_start) = self.offset_to_line_col(catch.span.start);
                let (line_end, col_end) = self.offset_to_line_col(catch.span.end);
                catch_ctx.record_var_location(var_name, line, col_start, line_end, col_end);
            }
            self.analyze_stmts(&catch.body.stmts, &mut catch_ctx);
            all_catches.push(catch_ctx);
        }

        // `merge_branches` already propagates a diverging side's reads/dead-writes
        // onto the surviving state (see its `if_ctx.diverges`/`else_ctx.diverges`
        // arms), so folding every catch through it — including diverging ones —
        // is what makes a diverging catch's reads still count as uses.
        let live_catches: Vec<&FlowState> = all_catches.iter().filter(|c| !c.diverges).collect();
        try_ctx.record_flag_guarded_defs(&pre_ctx, &live_catches);
        let mut result = try_ctx;
        for catch_ctx in all_catches {
            result = FlowState::merge_branches(&pre_ctx, result, Some(catch_ctx));
        }

        if let Some(finally_stmts) = &tc.finally {
            // `finally` runs no matter how control reaches it: the try body may
            // have completed successfully (`result`), or an exception may have
            // been thrown at ANY point in the try body and not yet reached a
            // catch (`catch_base`, the same conservative state catch blocks
            // themselves start from). Seed finally's view from the merge of
            // both, not just the optimistic success path, so a variable
            // reassigned only partway through the try body is correctly seen
            // as still possibly holding its earlier value inside finally.
            let mut finally_start =
                FlowState::merge_branches(&pre_ctx, result.clone(), Some(catch_base.clone()));
            for mut returned in self.finally_return_stack.pop().unwrap_or_default() {
                returned.diverges = false;
                finally_start = FlowState::merge_branches(&pre_ctx, finally_start, Some(returned));
            }
            let mut finally_ctx = finally_start.clone();
            finally_ctx.inside_finally = true;
            // finally always executes regardless of whether try/catch diverged
            finally_ctx.diverges = false;
            self.analyze_stmts(&finally_stmts.stmts, &mut finally_ctx);
            if finally_ctx.diverges {
                result.diverges = true;
            }
            // Code after the statement is reached only through `result` (try
            // success or a completed catch): an uncaught exception propagates
            // past it. Fold onto `result` only the variables `finally` touched —
            // an untouched var's Arc entry is reused from `finally_start` —
            // not the pessimistic state finally was seeded from.
            for (name, ty) in finally_ctx.vars.iter() {
                let untouched = finally_start
                    .vars
                    .get(name)
                    .is_some_and(|orig| Arc::ptr_eq(orig, ty));
                if untouched {
                    continue;
                }
                Arc::make_mut(&mut result.vars).insert(*name, ty.clone());
                if finally_ctx.assigned_vars.contains(name) {
                    Arc::make_mut(&mut result.assigned_vars).insert(*name);
                    Arc::make_mut(&mut result.possibly_assigned_vars).remove(name);
                } else if finally_ctx.possibly_assigned_vars.contains(name) {
                    Arc::make_mut(&mut result.possibly_assigned_vars).insert(*name);
                }
            }
            for name in finally_start.vars.keys() {
                if !finally_ctx.vars.contains_key(name) {
                    Arc::make_mut(&mut result.vars).remove(name);
                    Arc::make_mut(&mut result.assigned_vars).remove(name);
                    Arc::make_mut(&mut result.possibly_assigned_vars).remove(name);
                }
            }
            for (name, loc) in finally_ctx.var_locations.iter() {
                std::sync::Arc::make_mut(&mut result.var_locations)
                    .entry(*name)
                    .or_insert(*loc);
            }
            result.has_dynamic_var_def =
                result.has_dynamic_var_def || finally_ctx.has_dynamic_var_def;
            result.has_dynamic_var_read =
                result.has_dynamic_var_read || finally_ctx.has_dynamic_var_read;
            result.has_dynamic_tainted_var_def =
                result.has_dynamic_tainted_var_def || finally_ctx.has_dynamic_tainted_var_def;
            // Variables read in the finally block count as used — propagate reads back
            // so that the save-restore pattern (assign before try, restore in finally)
            // is not falsely flagged as UnusedVariable.
            for name in finally_ctx.read_vars.iter() {
                result.mark_read(*name);
                // If the try body overwrote this variable (making its pre-try write appear
                // dead), that pre-try write is NOT dead on the exception path (where the
                // overwrite never happened). Mark any pre-try writes as consumed so they
                // are not falsely reported.
                if let Some(locs) = pre_ctx.last_write_locs.get(name) {
                    for loc in locs {
                        std::sync::Arc::make_mut(&mut result.consumed_write_locs)
                            .insert((*name, *loc));
                    }
                }
            }
            std::sync::Arc::make_mut(&mut result.consumed_write_locs)
                .extend(finally_ctx.consumed_write_locs.iter().copied());
            // Remove pending writes consumed in the finally block.
            {
                let consumed = result.consumed_write_locs.clone();
                std::sync::Arc::make_mut(&mut result.last_write_locs).retain(|name, locs| {
                    locs.retain(|loc| !consumed.contains(&(*name, *loc)));
                    !locs.is_empty()
                });
            }
        }

        // Catch variables are bound by the clause, not explicitly assigned. Suppress
        // UnusedVariable for them by tracking their names in catch_var_names.
        for catch in tc.catches.iter() {
            if let Some(var) = &catch.var {
                let sym = mir_types::Name::from(var.or_error().trim_start_matches('$'));
                result.catch_var_names.insert(sym);
            }
        }

        *ctx = result;
    }
}

/// `for ($i = 0; $i < 10; …)`: every init assigns an int literal and the condition
/// compares one of those variables with an int literal, so the first check is decided.
fn first_check_holds(f: &ForStmt) -> bool {
    let mut starts: Vec<(&str, i64)> = Vec::new();
    for init in f.init.iter() {
        let ExprKind::Assign(a) = &init.kind else {
            return false;
        };
        match (&a.target.kind, &a.value.kind) {
            (ExprKind::Variable(name), ExprKind::Int(n))
                if a.op == AssignOp::Assign && !a.by_ref =>
            {
                starts.push((name.as_ref(), *n));
            }
            _ => return false,
        }
    }
    // An earlier comma-separated condition could reassign the counter.
    let [cond] = &*f.condition else {
        return false;
    };
    let ExprKind::Binary(b) = &cond.kind else {
        return false;
    };
    let start = |e: &php_ast::owned::Expr| match &e.kind {
        ExprKind::Variable(name) => starts
            .iter()
            .rev()
            .find(|(v, _)| *v == name.as_ref())
            .map(|(_, n)| *n),
        ExprKind::Int(n) => Some(*n),
        _ => None,
    };
    let (Some(l), Some(r)) = (start(&b.left), start(&b.right)) else {
        return false;
    };
    match b.op {
        BinaryOp::Less => l < r,
        BinaryOp::LessOrEqual => l <= r,
        BinaryOp::Greater => l > r,
        BinaryOp::GreaterOrEqual => l >= r,
        _ => false,
    }
}

/// Literal conditions that never terminate a loop: `true` or any nonzero int.
fn is_always_true_literal(condition: &php_ast::owned::Expr) -> bool {
    let mut cond = condition;
    while let ExprKind::Parenthesized(inner) = &cond.kind {
        cond = inner;
    }
    matches!(cond.kind, ExprKind::Bool(true)) || matches!(cond.kind, ExprKind::Int(n) if n != 0)
}

/// After `if (<guard>) { $x = ...; }`, `$x` is defined wherever the same guard
/// holds again, when the `defining` branch (then, or else for a negated guard) defines it on every path.
fn record_guarded_defs(
    guard: crate::flow_state::Guard,
    defining: &FlowState,
    post: &mut FlowState,
) {
    let newly_possible: Vec<Name> = post
        .possibly_assigned_vars
        .iter()
        .filter(|v| defining.var_is_defined_sym(**v) && **v != guard.var)
        .copied()
        .collect();
    for var in newly_possible {
        post.add_guarded_def(var, guard);
    }
}

/// `foreach (gen() as $ignored) { break; }` consumes the iterable for its side effects.
fn is_intentionally_unused_foreach_value(name: &str, body: &Stmt) -> bool {
    use php_ast::owned::StmtKind;
    fn only_break(stmt: &Stmt) -> bool {
        match &stmt.kind {
            StmtKind::Break(_) => true,
            StmtKind::Block(b) => b.stmts.len() == 1 && only_break(&b.stmts[0]),
            _ => false,
        }
    }
    matches!(name, "ignored" | "unused") || only_break(body)
}

/// `arr` with each generic array/list atom's element type replaced by `value`;
/// `None` when an atom is anything else (a shape, an object).
fn with_element_type(arr: &mir_types::Type, value: &mir_types::Type) -> Option<mir_types::Type> {
    if arr.types.is_empty() || value.is_empty() {
        return None;
    }
    let mut out = mir_types::Type::empty();
    for atom in &arr.types {
        let value = Box::new(value.clone());
        out.add_type(match atom {
            Atomic::TList { .. } => Atomic::TList { value },
            Atomic::TNonEmptyList { .. } => Atomic::TNonEmptyList { value },
            Atomic::TArray { key, .. } => Atomic::TArray {
                key: key.clone(),
                value,
            },
            Atomic::TNonEmptyArray { key, .. } => Atomic::TNonEmptyArray {
                key: key.clone(),
                value,
            },
            _ => return None,
        });
    }
    Some(out)
}

/// `$x = <scalar literal>;`, a statement that can't throw.
fn assigns_literal(stmt: &Stmt) -> bool {
    let php_ast::owned::StmtKind::Expression(expr) = &stmt.kind else {
        return false;
    };
    let ExprKind::Assign(a) = &expr.kind else {
        return false;
    };
    a.op == php_ast::ast::AssignOp::Assign
        && !a.by_ref
        && matches!(a.target.kind, ExprKind::Variable(_))
        && matches!(
            a.value.kind,
            ExprKind::Int(_)
                | ExprKind::Float(_)
                | ExprKind::String(_)
                | ExprKind::Bool(_)
                | ExprKind::Null
        )
}

/// For `switch (get_class($x))`, `switch ($x::class)` or `switch (gettype($x))`,
/// the labels that lead to a body as `subject === label || ...`, which narrows `$x`.
fn introspection_case_condition(
    subject: &php_ast::owned::Expr,
    labels: &[&php_ast::owned::Expr],
) -> Option<php_ast::owned::Expr> {
    let introspects = match &subject.kind {
        ExprKind::FunctionCall(call) => call.name.kind.name_bare().is_some_and(|n| {
            ["get_class", "gettype", "get_debug_type"]
                .iter()
                .any(|f| n.eq_ignore_ascii_case(f))
        }),
        ExprKind::ClassConstAccess(cc) => {
            matches!(&cc.member.kind, ExprKind::Identifier(m) if m.as_ref() == "class")
        }
        _ => false,
    };
    // Both sides are non-numeric strings, so the loose comparison is an identity check.
    if !introspects
        || !labels
            .iter()
            .all(|l| matches!(l.kind, ExprKind::String(_) | ExprKind::ClassConstAccess(_)))
    {
        return None;
    }
    labels
        .iter()
        .map(|label| php_ast::owned::Expr {
            kind: ExprKind::Binary(Box::new(php_ast::owned::BinaryExpr {
                left: subject.clone(),
                op: BinaryOp::Identical,
                right: (*label).clone(),
            })),
            span: label.span,
        })
        .reduce(|acc, next| php_ast::owned::Expr {
            span: acc.span,
            kind: ExprKind::Binary(Box::new(php_ast::owned::BinaryExpr {
                left: acc,
                op: BinaryOp::BooleanOr,
                right: next,
            })),
        })
}

/// `!headers_sent()`.
fn is_headers_unsent_check(cond: &php_ast::owned::Expr) -> bool {
    let ExprKind::UnaryPrefix(not) = &cond.kind else {
        return false;
    };
    not.op == php_ast::ast::UnaryPrefixOp::BooleanNot
        && matches!(
            &not.operand.kind,
            ExprKind::FunctionCall(call) if call.name.kind.name_bare().is_some_and(|n| n.eq_ignore_ascii_case("headers_sent"))
        )
}

/// A foreach value over an array whose element taint is split by class keeps the split.
fn inherit_class_taints(
    ctx: &mut FlowState,
    iterable: &php_ast::owned::Expr,
    value: &str,
    iterable_taint: crate::taint::Taint,
) {
    let ExprKind::Variable(array) = &crate::taint::unwrap_parens(iterable).kind else {
        return;
    };
    let Some(split) = ctx.class_taints(array) else {
        return;
    };
    if ctx.var_taint(array) == iterable_taint && ctx.var_taint(value) == iterable_taint {
        ctx.set_class_taints(value, split);
    }
}

/// Statements holding an output mode switch, `if (!self::$asFile) { echo htmlspecialchars($s); return; }`,
/// whose raw echoes write the other format.
pub(super) fn has_escaped_html_mode(stmts: &[Stmt]) -> bool {
    use php_ast::owned::StmtKind;
    stmts.iter().any(|stmt| {
        let StmtKind::If(if_stmt) = &stmt.kind else {
            return false;
        };
        let then_leaves = match &if_stmt.then_branch.kind {
            StmtKind::Block(b) => b.stmts.last().is_some_and(leaves_body),
            _ => leaves_body(&if_stmt.then_branch),
        };
        if_stmt.elseif_branches.is_empty()
            && (if_stmt.else_branch.is_some() || then_leaves)
            && is_mode_condition(&if_stmt.condition)
            && echoes_only_escaped_html(&if_stmt.then_branch)
    })
}

fn leaves_body(stmt: &Stmt) -> bool {
    use php_ast::owned::StmtKind;
    match &stmt.kind {
        StmtKind::Return(_) | StmtKind::Throw(_) => true,
        StmtKind::Expression(e) => matches!(e.kind, ExprKind::Throw(_) | ExprKind::Exit(_)),
        _ => false,
    }
}

/// A condition reading no variable but `$this`, like `!self::$asFile`.
fn is_mode_condition(cond: &php_ast::owned::Expr) -> bool {
    use php_ast::owned::visitor::{walk_owned_expr, OwnedVisitor};
    use php_ast::owned::Expr;
    use std::ops::ControlFlow;

    struct Scan;
    impl OwnedVisitor for Scan {
        type Break = ();
        fn visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            match &expr.kind {
                ExprKind::Variable(v) if v.trim_start_matches('$') != "this" => {
                    ControlFlow::Break(())
                }
                ExprKind::VariableVariable(_)
                | ExprKind::Closure(_)
                | ExprKind::ArrowFunction(_) => ControlFlow::Break(()),
                _ => walk_owned_expr(self, expr),
            }
        }
    }
    Scan.visit_expr(cond).is_continue()
}

/// A branch with at least one `echo`, each of which prints only `htmlspecialchars()` results.
fn echoes_only_escaped_html(branch: &Stmt) -> bool {
    use php_ast::owned::visitor::{walk_owned_expr, walk_owned_stmt, OwnedVisitor};
    use php_ast::owned::{Expr, StmtKind};
    use std::ops::ControlFlow;

    struct Scan {
        escaped: bool,
    }
    impl OwnedVisitor for Scan {
        type Break = ();
        fn visit_stmt(&mut self, stmt: &Stmt) -> ControlFlow<()> {
            match &stmt.kind {
                StmtKind::Echo(exprs) => {
                    let all = exprs.iter().all(|e| {
                        crate::security::html_escape_call_quotes(crate::taint::unwrap_parens(e))
                            .is_some()
                    });
                    if !all {
                        return ControlFlow::Break(());
                    }
                    self.escaped = true;
                    ControlFlow::Continue(())
                }
                StmtKind::InlineHtml(_) => ControlFlow::Break(()),
                _ => walk_owned_stmt(self, stmt),
            }
        }
        fn visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            match &expr.kind {
                ExprKind::Print(_) => ControlFlow::Break(()),
                _ => walk_owned_expr(self, expr),
            }
        }
    }
    let mut scan = Scan { escaped: false };
    scan.visit_stmt(branch).is_continue() && scan.escaped
}

/// The value a foreach body stores back into every element it visits, `$a[$k] = esc($v)` in
/// `foreach ($a as $k => $v)`: a computed value stored by a top-level statement of a body that
/// leaves no iteration early and writes `$a` nowhere else.
fn overwritten_element_value<'a>(
    body: &'a Stmt,
    arr: &str,
    key: &str,
) -> Option<&'a php_ast::owned::Expr> {
    use php_ast::owned::visitor::{walk_owned_expr, walk_owned_stmt, OwnedVisitor};
    use php_ast::owned::{Expr, StmtKind};
    use std::ops::ControlFlow;

    struct Scan<'s> {
        arr: &'s str,
        key: &'s str,
        arr_writes: usize,
        key_written: bool,
        leaves: bool,
    }
    fn root(expr: &Expr) -> Option<&str> {
        match &expr.kind {
            ExprKind::Variable(v) => Some(v.trim_start_matches('$')),
            ExprKind::ArrayAccess(aa) => root(&aa.array),
            _ => None,
        }
    }
    impl OwnedVisitor for Scan<'_> {
        type Break = ();
        fn visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if let ExprKind::Assign(a) = &expr.kind {
                let target = root(&a.target);
                self.arr_writes += usize::from(
                    target == Some(self.arr) || (a.by_ref && root(&a.value) == Some(self.arr)),
                );
                self.key_written |= target == Some(self.key);
            }
            walk_owned_expr(self, expr)
        }
        fn visit_stmt(&mut self, stmt: &Stmt) -> ControlFlow<()> {
            match &stmt.kind {
                StmtKind::Break(_)
                | StmtKind::Continue(_)
                | StmtKind::Return(_)
                | StmtKind::Goto(_) => self.leaves = true,
                StmtKind::Unset(_) | StmtKind::Global(_) | StmtKind::StaticVar(_) => {
                    self.arr_writes += 2
                }
                _ => {}
            }
            walk_owned_stmt(self, stmt)
        }
    }
    let stmts = match &body.kind {
        StmtKind::Block(b) => &b.stmts[..],
        _ => std::slice::from_ref(body),
    };
    let value = stmts.iter().find_map(|stmt| {
        let StmtKind::Expression(e) = &stmt.kind else {
            return None;
        };
        let ExprKind::Assign(a) = &e.kind else {
            return None;
        };
        let ExprKind::ArrayAccess(aa) = &a.target.kind else {
            return None;
        };
        let stores_element = a.op == AssignOp::Assign
            && !a.by_ref
            && extract_simple_var(&aa.array) == Some(arr)
            && aa.index.as_ref().and_then(extract_simple_var) == Some(key);
        // A stored variable may carry taint in its properties that its own taint leaves out.
        let computed = !matches!(
            a.value.kind,
            ExprKind::Variable(_) | ExprKind::PropertyAccess(_) | ExprKind::ArrayAccess(_)
        );
        (stores_element && computed).then_some(&a.value)
    })?;
    let mut scan = Scan {
        arr,
        key,
        arr_writes: 0,
        key_written: false,
        leaves: false,
    };
    let _ = scan.visit_stmt(body);
    (scan.arr_writes == 1 && !scan.key_written && !scan.leaves).then_some(value)
}
