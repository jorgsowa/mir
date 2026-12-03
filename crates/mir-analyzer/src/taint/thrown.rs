//! Taint of exception messages: what a `try` body's own calls throw, from their summaries.

use std::ops::ControlFlow;

use php_ast::owned::visitor::OwnedVisitor;
use php_ast::owned::{Expr, ExprKind, Stmt, StmtKind};

use super::*;
use crate::ast_ext::FunctionRefExt as _;
use crate::ast_ext::NameResolveExt as _;

/// Taint of the messages the program's own functions and methods called in `stmts` throw
/// without catching, given what each call passes.
pub fn calls_thrown_message(
    stmts: &[Stmt],
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    let mut scan = Scan {
        ctx,
        db,
        file,
        taint: Taint::NONE,
    };
    for stmt in stmts {
        let _ = scan.visit_stmt(stmt);
    }
    scan.taint
}

struct Scan<'a> {
    ctx: &'a FlowState,
    db: &'a dyn crate::db::MirDatabase,
    file: &'a str,
    taint: Taint,
}

impl Scan<'_> {
    fn add(
        &mut self,
        location: Option<&mir_types::Location>,
        params: &[mir_codebase::DeclaredParam],
        args: &[php_ast::owned::Arg],
        receiver: Option<&Expr>,
        reads_source: impl FnOnce() -> bool,
        summary: impl FnOnce() -> Option<TaintSummary>,
    ) {
        let (ctx, db, file) = (self.ctx, self.db, self.file);
        if CalleeBody::of(location, file) != CalleeBody::Summarized
            || demanding_taint(args_taint(args, ctx, db, file), ctx).is_empty() && !reads_source()
        {
            return;
        }
        if let Some(summary) = summary().filter(|s| !s.throws.is_empty()) {
            self.taint |= resolve_labels(summary.throws, |slot| {
                summary.slot_taint(slot, receiver, params, args, ctx, db, file)
            });
        }
    }

    fn add_method(
        &mut self,
        class: &str,
        method: &Expr,
        args: &[php_ast::owned::Arg],
        receiver: Option<&Expr>,
    ) {
        let ExprKind::Identifier(name) = &method.kind else {
            return;
        };
        let lower = crate::util::php_ident_lowercase(name);
        let here = crate::db::Fqcn::from_str(self.db, class);
        let Some((owner, m)) = crate::db::find_method_respecting_precedence(self.db, here, &lower)
        else {
            return;
        };
        let (db, file) = (self.db, self.file);
        if !crate::db::taint_sources::method_may_throw(db, file, owner.as_ref(), &lower) {
            return;
        }
        self.add(
            m.location.as_ref(),
            &m.params,
            args,
            receiver,
            || crate::db::taint_sources::method_reads_source(db, file, owner.as_ref(), &lower),
            || crate::db::method_taint_summary(db, file, owner.as_ref(), &lower),
        );
    }

    fn receiver_class(&self, object: &Expr) -> Option<std::sync::Arc<str>> {
        match &object.kind {
            ExprKind::Variable(var) if var.as_ref() == "this" => self.ctx.self_fqcn.clone(),
            ExprKind::Variable(var) => match self.ctx.get_var(var).types.as_slice() {
                [mir_types::Atomic::TNamedObject { fqcn, .. }] => {
                    Some(std::sync::Arc::from(fqcn.as_str()))
                }
                _ => None,
            },
            _ => None,
        }
    }
}

impl OwnedVisitor for Scan<'_> {
    type Break = ();

    fn visit_stmt(&mut self, stmt: &Stmt) -> ControlFlow<()> {
        match &stmt.kind {
            // A nested `try` decides itself what reaches here.
            StmtKind::Function(_) | StmtKind::Class(_) | StmtKind::TryCatch(_) => {
                ControlFlow::Continue(())
            }
            _ => crate::recursion::walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        match &expr.kind {
            ExprKind::Closure(_) | ExprKind::ArrowFunction(_) => return ControlFlow::Continue(()),
            ExprKind::FunctionCall(fc) => {
                let func = fc
                    .name
                    .kind
                    .function_ref(self.db, self.file)
                    .and_then(|name| name.find(self.db, self.file).map(|(_, func)| func));
                let (db, file) = (self.db, self.file);
                if let Some(func) =
                    func.filter(|f| crate::db::taint_sources::function_may_throw(db, file, &f.fqn))
                {
                    self.add(
                        func.location.as_ref(),
                        &func.params,
                        &fc.args,
                        None,
                        || crate::db::taint_sources::function_reads_source(db, file, &func.fqn),
                        || crate::db::function_taint_summary(db, file, func.fqn.as_ref()),
                    );
                }
            }
            ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) => {
                if let Some(class) = self.receiver_class(&mc.object) {
                    self.add_method(&class, &mc.method, &mc.args, Some(&mc.object));
                }
            }
            ExprKind::StaticMethodCall(smc) => {
                let class = match smc
                    .class
                    .kind
                    .resolve_name_ref(self.db, self.file)
                    .as_deref()
                {
                    Some("self" | "static") => self.ctx.self_fqcn.clone(),
                    Some("parent") => self.ctx.parent_fqcn.clone(),
                    Some(named) => Some(std::sync::Arc::from(named)),
                    None => None,
                };
                if let Some(class) = class {
                    self.add_method(&class, &smc.method, &smc.args, None);
                }
            }
            _ => {}
        }
        crate::recursion::walk_expr(self, expr)
    }
}
