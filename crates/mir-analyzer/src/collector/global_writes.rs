use crate::ast_ext::ByteStringExt as _;
use std::ops::ControlFlow;
use std::sync::Arc;

use php_ast::owned::visitor::{walk_owned_expr, OwnedVisitor};
use php_ast::owned::{CatchClause, Expr, ExprKind, Stmt, StmtKind};
use rustc_hash::{FxHashMap, FxHashSet};

use super::DefinitionCollector;
use mir_types::{Atomic, Type};

/// The value each global variable written in a file holds: `Some` while every write stores a
/// `new` object of one class, `None` once any write stores something else.
#[derive(Default)]
pub(super) struct GlobalWrites(FxHashMap<Arc<str>, Option<Type>>);

impl GlobalWrites {
    fn record(&mut self, name: &str, ty: Option<Type>) {
        match self.0.entry(Arc::from(name)) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(ty);
            }
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                if *entry.get() != ty {
                    entry.insert(None);
                }
            }
        }
    }

    pub(super) fn into_sorted(self) -> Vec<(Arc<str>, Option<Type>)> {
        let mut out: Vec<_> = self.0.into_iter().collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }
}

/// A write to a variable: the class name of a `new` it stores, or `None` for any other value.
type Write = (String, Option<php_ast::owned::Name>);

struct Writes<'g> {
    /// `None` at file scope, where every variable is global.
    globals: Option<&'g FxHashSet<String>>,
    out: Vec<Write>,
}

impl Writes<'_> {
    fn is_global(&self, name: &str) -> bool {
        self.globals.is_none_or(|g| g.contains(name))
    }

    fn write(&mut self, name: &str, class: Option<&php_ast::owned::Name>) {
        if self.is_global(name) {
            self.out.push((name.to_string(), class.cloned()));
        }
    }

    /// Every variable named in a destructuring or `foreach` target.
    fn write_all_in(&mut self, target: &Expr) {
        struct Vars<'w, 'g>(&'w mut Writes<'g>);
        impl OwnedVisitor for Vars<'_, '_> {
            type Break = ();
            fn visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
                if let ExprKind::Variable(v) = &expr.kind {
                    self.0.write(v.trim_start_matches('$'), None);
                }
                walk_owned_expr(self, expr)
            }
        }
        let _ = Vars(self).visit_expr(target);
    }
}

fn root_var(expr: &Expr) -> Option<&str> {
    match &expr.kind {
        ExprKind::Variable(v) => Some(v.trim_start_matches('$')),
        ExprKind::ArrayAccess(aa) => root_var(&aa.array),
        _ => None,
    }
}

/// `$GLOBALS['name']`.
fn globals_element(expr: &Expr) -> Option<&str> {
    let ExprKind::ArrayAccess(aa) = &expr.kind else {
        return None;
    };
    let ExprKind::Variable(base) = &aa.array.kind else {
        return None;
    };
    if base.trim_start_matches('$') != "GLOBALS" {
        return None;
    }
    match &aa.index.as_ref()?.kind {
        ExprKind::String(s) => Some(s.as_str()),
        _ => None,
    }
}

fn new_class_name(value: &Expr) -> Option<&php_ast::owned::Name> {
    let ExprKind::New(new) = &value.kind else {
        return None;
    };
    match &new.class.kind {
        ExprKind::Name(name) => Some(name),
        _ => None,
    }
}

impl OwnedVisitor for Writes<'_> {
    type Break = ();

    fn visit_stmt(&mut self, stmt: &Stmt) -> ControlFlow<()> {
        match &stmt.kind {
            StmtKind::Function(_)
            | StmtKind::Class(_)
            | StmtKind::Interface(_)
            | StmtKind::Trait(_)
            | StmtKind::Enum(_) => return ControlFlow::Continue(()),
            StmtKind::Foreach(f) => {
                if let Some(key) = &f.key {
                    self.write_all_in(key);
                }
                self.write_all_in(&f.value);
            }
            StmtKind::Unset(vars) => {
                for var in vars.iter() {
                    if let ExprKind::Variable(v) = &var.kind {
                        self.write(v.trim_start_matches('$'), None);
                    }
                }
            }
            _ => {}
        }
        php_ast::owned::visitor::walk_owned_stmt(self, stmt)
    }

    fn visit_catch_clause(&mut self, catch: &CatchClause) -> ControlFlow<()> {
        if let Some(var) = catch.var.as_ref().and_then(|v| v.as_str()) {
            self.write(var.trim_start_matches('$'), None);
        }
        php_ast::owned::visitor::walk_owned_catch_clause(self, catch)
    }

    fn visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        match &expr.kind {
            ExprKind::Closure(_) | ExprKind::ArrowFunction(_) => {
                return ControlFlow::Continue(());
            }
            ExprKind::Assign(a) => {
                let plain = a.op == php_ast::ast::AssignOp::Assign && !a.by_ref;
                let class = plain.then(|| new_class_name(&a.value)).flatten();
                match &a.target.kind {
                    ExprKind::Variable(v) => self.write(v.trim_start_matches('$'), class),
                    ExprKind::ArrayAccess(_) => match globals_element(&a.target) {
                        Some(name) => self.out.push((name.to_string(), class.cloned())),
                        None => {
                            if let Some(name) = root_var(&a.target) {
                                self.write(name, None);
                            }
                        }
                    },
                    ExprKind::Array(_) => self.write_all_in(&a.target),
                    _ => {}
                }
                if a.by_ref {
                    if let Some(name) = root_var(&a.value) {
                        self.write(name, None);
                    }
                }
            }
            _ => {}
        }
        walk_owned_expr(self, expr)
    }
}

impl DefinitionCollector<'_> {
    /// Record the global variables `stmts` write: all variables at file scope, else only those a
    /// `global` statement in them names.
    pub(super) fn collect_global_writes(&mut self, stmts: &[Stmt], file_scope: bool) {
        let globals: FxHashSet<String>;
        let scope = if file_scope {
            None
        } else {
            globals = declared_globals(stmts);
            Some(&globals)
        };
        let mut writes = Writes {
            globals: scope,
            out: Vec::new(),
        };
        for stmt in stmts {
            let _ = writes.visit_stmt(stmt);
        }
        let resolved: Vec<(String, Option<Type>)> = writes
            .out
            .into_iter()
            .map(|(name, class)| {
                let ty = class.and_then(|name| {
                    let fqcn = self.resolve_ast_name(&name);
                    let fqcn = fqcn.trim_start_matches('\\');
                    let lower = fqcn.to_ascii_lowercase();
                    (!matches!(lower.as_str(), "self" | "static" | "parent")).then(|| {
                        Type::single(Atomic::TNamedObject {
                            fqcn: fqcn.into(),
                            type_params: Vec::new().into(),
                        })
                    })
                });
                (name, ty)
            })
            .collect();
        for (name, ty) in resolved {
            self.global_writes.record(&name, ty);
        }
    }
}

/// Names a `global` statement anywhere in `stmts` imports, outside nested declarations.
fn declared_globals(stmts: &[Stmt]) -> FxHashSet<String> {
    struct Globals(FxHashSet<String>);
    impl OwnedVisitor for Globals {
        type Break = ();
        fn visit_stmt(&mut self, stmt: &Stmt) -> ControlFlow<()> {
            match &stmt.kind {
                StmtKind::Function(_)
                | StmtKind::Class(_)
                | StmtKind::Interface(_)
                | StmtKind::Trait(_)
                | StmtKind::Enum(_) => return ControlFlow::Continue(()),
                StmtKind::Global(vars) => {
                    for var in vars.iter() {
                        if let ExprKind::Variable(v) = &var.kind {
                            self.0.insert(v.trim_start_matches('$').to_string());
                        }
                    }
                }
                _ => {}
            }
            php_ast::owned::visitor::walk_owned_stmt(self, stmt)
        }
        fn visit_expr(&mut self, _expr: &Expr) -> ControlFlow<()> {
            ControlFlow::Continue(())
        }
    }
    let mut globals = Globals(FxHashSet::default());
    for stmt in stmts {
        let _ = globals.visit_stmt(stmt);
    }
    globals.0
}
