//! Private properties whose values the class fixes: a literal-list default nothing changes, or
//! literal strings only.

use crate::ast_ext::ByteStringExt as _;
use crate::ast_ext::FunctionRefExt as _;
use std::ops::ControlFlow;
use std::sync::Arc;

use mir_types::Name;
use php_ast::ast::{UnaryPrefixOp, Visibility};
use php_ast::owned::visitor::{walk_owned_expr, walk_owned_stmt, OwnedVisitor};
use php_ast::owned::{Arg, ClassMemberKind, Expr, ExprKind, Stmt, StmtKind};
use rustc_hash::{FxHashMap, FxHashSet};

use super::taint_sources::prop_key;
use crate::db::{MirDatabase, SourceFile};

/// `(class, property key)` of each private property with a list of literals as its default that
/// nothing writes, keyed like [`prop_key`].
#[salsa::tracked]
pub(crate) fn file_fixed_private_props(
    db: &dyn MirDatabase,
    file: SourceFile,
) -> Arc<FxHashSet<(Name, Name)>> {
    let path = Arc::clone(file.path(db));
    let version = crate::db::queries::db_php_version(db);
    let text = &file.text(db);
    let parsed = db.batch_parse(&path, text, version).unwrap_or_else(|| {
        Arc::new(crate::recursion::parse_for_file(
            &path,
            text.as_ref(),
            version,
        ))
    });
    let mut fixed = FxHashSet::default();
    crate::body_analysis::for_each_file_scope_decl(&parsed.program.stmts, &mut |stmt| {
        let StmtKind::Class(decl) = &stmt.kind else {
            return;
        };
        let Some(name) = decl.name.as_ref().and_then(|n| n.as_str()) else {
            return;
        };
        let _scope = crate::db::ns_scope::enter(db, &path, stmt.span.start);
        let mut writes = Writes::new(db, &path);
        let mut candidates = Vec::new();
        for member in decl.body.members.iter() {
            match &member.kind {
                // A trait's methods and a by-ref return can change the property unseen here.
                ClassMemberKind::TraitUse(_) => return,
                ClassMemberKind::Method(m) if m.by_ref => return,
                ClassMemberKind::Property(p)
                    if p.modifiers.visibility == Some(Visibility::Private)
                        && p.default.as_ref().is_some_and(is_literal_list)
                        && p.hooks.is_empty() =>
                {
                    candidates.push(prop_key(
                        p.name.as_str().unwrap_or(""),
                        p.modifiers.is_static,
                    ));
                }
                _ => {}
            }
            let _ = writes.visit_class_member(member);
        }
        if writes.unknown {
            return;
        }
        let class = Name::new(&crate::db::prefix_file_namespace(db, &path, name));
        for key in candidates {
            if !writes.props.contains(&key) && !writes.assigned.contains_key(&key) {
                fixed.insert((class, key));
            }
        }
    });
    Arc::new(fixed)
}

/// `(class, property)` of each instance property declared with `[]` as its default.
#[salsa::tracked]
pub(crate) fn file_empty_array_props(
    db: &dyn MirDatabase,
    file: SourceFile,
) -> Arc<FxHashSet<(Name, Name)>> {
    let path = Arc::clone(file.path(db));
    let version = crate::db::queries::db_php_version(db);
    let text = &file.text(db);
    let parsed = db.batch_parse(&path, text, version).unwrap_or_else(|| {
        Arc::new(crate::recursion::parse_for_file(
            &path,
            text.as_ref(),
            version,
        ))
    });
    let mut empty = FxHashSet::default();
    crate::body_analysis::for_each_file_scope_decl(&parsed.program.stmts, &mut |stmt| {
        let StmtKind::Class(decl) = &stmt.kind else {
            return;
        };
        let Some(name) = decl.name.as_ref().and_then(|n| n.as_str()) else {
            return;
        };
        let _scope = crate::db::ns_scope::enter(db, &path, stmt.span.start);
        let class = Name::new(&crate::db::prefix_file_namespace(db, &path, name));
        for member in decl.body.members.iter() {
            if let ClassMemberKind::Property(p) = &member.kind {
                let is_empty = p
                    .default
                    .as_ref()
                    .is_some_and(|d| matches!(&d.kind, ExprKind::Array(items) if items.is_empty()));
                if is_empty && !p.modifiers.is_static {
                    empty.insert((class, Name::new(p.name.as_str().unwrap_or(""))));
                }
            }
        }
    });
    Arc::new(empty)
}

/// Literal string values by `(class, property key)`.
pub(crate) type LiteralProps = Arc<FxHashMap<(Name, Name), Arc<[Arc<str>]>>>;

/// The literal strings each private property of the file's classes can hold, when it can hold
/// nothing else: its default, the literals the class assigns it, and the default of a
/// constructor parameter assigned to it or promoted to it. A caller passing another value to
/// that parameter is not seen.
#[salsa::tracked]
pub(crate) fn file_literal_private_props(db: &dyn MirDatabase, file: SourceFile) -> LiteralProps {
    let path = Arc::clone(file.path(db));
    let version = crate::db::queries::db_php_version(db);
    let text = &file.text(db);
    let parsed = db.batch_parse(&path, text, version).unwrap_or_else(|| {
        Arc::new(crate::recursion::parse_for_file(
            &path,
            text.as_ref(),
            version,
        ))
    });
    let mut out = FxHashMap::default();
    crate::body_analysis::for_each_file_scope_decl(&parsed.program.stmts, &mut |stmt| {
        let StmtKind::Class(decl) = &stmt.kind else {
            return;
        };
        let Some(name) = decl.name.as_ref().and_then(|n| n.as_str()) else {
            return;
        };
        let _scope = crate::db::ns_scope::enter(db, &path, stmt.span.start);
        let mut writes = Writes::new(db, &path);
        // Each candidate's initial value: `None` when it isn't a literal string.
        let mut candidates: Vec<(Name, Option<Arc<str>>, bool)> = Vec::new();
        for member in decl.body.members.iter() {
            match &member.kind {
                ClassMemberKind::TraitUse(_) => return,
                ClassMemberKind::Method(m) if m.by_ref => return,
                ClassMemberKind::Property(p)
                    if p.modifiers.visibility == Some(Visibility::Private)
                        && p.hooks.is_empty() =>
                {
                    let key = prop_key(p.name.as_str().unwrap_or(""), p.modifiers.is_static);
                    match &p.default {
                        Some(default) => candidates.push((key, literal_string(default), true)),
                        None => candidates.push((key, None, false)),
                    }
                }
                ClassMemberKind::Method(m)
                    if m.name
                        .as_str()
                        .is_some_and(|n| n.eq_ignore_ascii_case("__construct")) =>
                {
                    for param in m.params.iter() {
                        let default = param.default.as_ref().and_then(literal_string);
                        let Some(param_name) = param.name.as_str() else {
                            continue;
                        };
                        if param.modifiers.visibility.is_some() {
                            if param.modifiers.visibility == Some(Visibility::Private)
                                && param.hooks.is_empty()
                            {
                                candidates.push((prop_key(param_name, false), default, true));
                            }
                        } else if let Some(default) = default {
                            writes.ctor_defaults.insert(param_name.to_string(), default);
                        }
                    }
                }
                _ => {}
            }
            let _ = writes.visit_class_member(member);
            writes.ctor_defaults.clear();
        }
        if writes.unknown {
            return;
        }
        let class = Name::new(&crate::db::prefix_file_namespace(db, &path, name));
        for (key, initial, has_initial) in candidates {
            if writes.props.contains(&key) {
                continue;
            }
            let assigned = writes.assigned.get(&key).map_or(&[][..], Vec::as_slice);
            if has_initial && initial.is_none() {
                continue;
            }
            let Some(mut values) = assigned.iter().cloned().collect::<Option<Vec<_>>>() else {
                continue;
            };
            values.extend(initial);
            values.dedup();
            if !values.is_empty() {
                out.insert((class, key), Arc::from(values));
            }
        }
    });
    Arc::new(out)
}

fn literal_string(expr: &Expr) -> Option<Arc<str>> {
    match &expr.kind {
        ExprKind::String(s) => Some(Arc::from(s.as_str())),
        ExprKind::Parenthesized(inner) => literal_string(inner),
        _ => None,
    }
}

/// Properties any code in a class may write, by name on any object.
struct Writes<'a> {
    db: &'a dyn MirDatabase,
    path: &'a str,
    /// Written other than by a plain `=`.
    props: FxHashSet<Name>,
    /// Values a plain `=` assigns: `None` for one that isn't a literal string.
    assigned: FxHashMap<Name, Vec<Option<Arc<str>>>>,
    /// Literal string defaults of the constructor's parameters while it is visited.
    ctor_defaults: FxHashMap<String, Arc<str>>,
    /// A property with a computed name, or a `clone with`, may write any of them.
    unknown: bool,
}

impl<'a> Writes<'a> {
    fn new(db: &'a dyn MirDatabase, path: &'a str) -> Self {
        Writes {
            db,
            path,
            props: FxHashSet::default(),
            assigned: FxHashMap::default(),
            ctor_defaults: FxHashMap::default(),
            unknown: false,
        }
    }

    /// The property key a plain assignment target names.
    fn assigned_key(target: &Expr) -> Option<Name> {
        match &target.kind {
            ExprKind::PropertyAccess(pa) | ExprKind::NullsafePropertyAccess(pa) => {
                let prop = crate::expr::helpers::extract_string_from_expr(&pa.property)?;
                Some(prop_key(&prop, false))
            }
            ExprKind::StaticPropertyAccess(spa) => match &spa.member.kind {
                ExprKind::Variable(prop) | ExprKind::Identifier(prop) => {
                    Some(prop_key(prop.trim_start_matches('$'), true))
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn assigned_value(&self, value: &Expr) -> Option<Arc<str>> {
        match &value.kind {
            ExprKind::Variable(var) => self.ctor_defaults.get(var.trim_start_matches('$')).cloned(),
            _ => literal_string(value),
        }
    }

    fn place(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Parenthesized(inner) => self.place(inner),
            ExprKind::ArrayAccess(aa) => self.place(&aa.array),
            ExprKind::Array(items) => {
                for item in items.iter() {
                    self.place(item.value());
                }
            }
            ExprKind::PropertyAccess(pa) | ExprKind::NullsafePropertyAccess(pa) => {
                if let Some(prop) = crate::expr::helpers::extract_string_from_expr(&pa.property) {
                    self.props.insert(prop_key(&prop, false));
                }
            }
            ExprKind::StaticPropertyAccess(spa) => {
                if let ExprKind::Variable(prop) | ExprKind::Identifier(prop) = &spa.member.kind {
                    self.props
                        .insert(prop_key(prop.trim_start_matches('$'), true));
                }
            }
            _ => {}
        }
    }

    fn args(&mut self, args: &[Arg], by_ref: impl Fn(usize) -> bool) {
        for (i, arg) in args.iter().enumerate() {
            if let Some(value) = arg.value().filter(|_| arg.name.is_some() || by_ref(i)) {
                self.place(value);
            }
        }
    }

    fn function_params(
        &self,
        name: &Expr,
    ) -> Option<Arc<[mir_codebase::definitions::DeclaredParam]>> {
        let name = name.kind.function_ref(self.db, self.path)?;
        let find = |fqn: &str| {
            crate::db::find_function_from(
                self.db,
                self.path,
                crate::db::Fqcn::from_str(self.db, fqn),
            )
        };
        let def = find(&name.qualified).or_else(|| name.global.and_then(find))?;
        Some(Arc::clone(&def.params))
    }
}

impl OwnedVisitor for Writes<'_> {
    type Break = ();

    fn visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        match &expr.kind {
            ExprKind::Assign(a) => {
                match Self::assigned_key(&a.target)
                    .filter(|_| a.op == php_ast::ast::AssignOp::Assign && !a.by_ref)
                {
                    Some(key) => {
                        let value = self.assigned_value(&a.value);
                        self.assigned.entry(key).or_default().push(value);
                    }
                    None => self.place(&a.target),
                }
                if a.by_ref {
                    self.place(&a.value);
                }
            }
            ExprKind::UnaryPrefix(u)
                if matches!(
                    u.op,
                    UnaryPrefixOp::PreIncrement | UnaryPrefixOp::PreDecrement
                ) =>
            {
                self.place(&u.operand)
            }
            ExprKind::UnaryPostfix(u) => self.place(&u.operand),
            ExprKind::FunctionCall(fc) => match self.function_params(&fc.name) {
                Some(params) => self.args(&fc.args, |i| {
                    params
                        .get(i)
                        .or_else(|| params.last().filter(|p| p.is_variadic))
                        .is_some_and(|p| p.is_byref)
                }),
                None => self.args(&fc.args, |_| true),
            },
            ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) => {
                self.args(&mc.args, |_| true)
            }
            ExprKind::StaticMethodCall(smc) => self.args(&smc.args, |_| true),
            ExprKind::StaticMethodCallDynamic(smc) => self.args(&smc.args, |_| true),
            ExprKind::New(n) => self.args(&n.args, |_| true),
            ExprKind::PropertyAccess(pa) | ExprKind::NullsafePropertyAccess(pa)
                if crate::expr::helpers::extract_string_from_expr(&pa.property).is_none() =>
            {
                self.unknown = true
            }
            ExprKind::StaticPropertyAccessDynamic { .. } | ExprKind::CloneWith(..) => {
                self.unknown = true
            }
            _ => {}
        }
        walk_owned_expr(self, expr)
    }

    fn visit_stmt(&mut self, stmt: &Stmt) -> ControlFlow<()> {
        match &stmt.kind {
            StmtKind::Unset(exprs) => exprs.iter().for_each(|e| self.place(e)),
            StmtKind::Foreach(f) if f.by_ref => self.place(&f.expr),
            _ => {}
        }
        walk_owned_stmt(self, stmt)
    }
}

fn is_literal_list(expr: &Expr) -> bool {
    let ExprKind::Array(items) = &expr.kind else {
        return false;
    };
    items.iter().all(|item| {
        !item.is_spread()
            && !item.is_by_ref()
            && matches!(item.value().kind, ExprKind::String(_) | ExprKind::Int(_))
    })
}

/// The literal strings `$this->prop` (or `self::$prop` when `is_static`) can hold in `class`,
/// when it is a private property that can hold nothing else.
pub(crate) fn literal_property_values(
    db: &dyn MirDatabase,
    class: &str,
    prop: &str,
    is_static: bool,
) -> Option<Arc<[Arc<str>]>> {
    let def = crate::db::find_property_in_class(db, crate::db::Fqcn::from_str(db, class), prop)?;
    let file = db.lookup_source_file(def.location.as_ref()?.file.as_ref())?;
    file_literal_private_props(db, file)
        .get(&(Name::new(class), prop_key(prop, is_static)))
        .cloned()
}
