//! The `args` schemas `register_rest_route()` gives each handler. WordPress validates and
//! sanitizes those request parameters before it calls the handler, so reads of them inside it
//! carry only what the schema lets through.

use std::ops::ControlFlow;
use std::sync::Arc;

use mir_types::Name;
use php_ast::ast::AssignOp;
use php_ast::owned::visitor::OwnedVisitor;
use php_ast::owned::{Arg, ClassMember, ClassMemberKind, Expr, ExprKind, Stmt, StmtKind};
use rustc_hash::FxHashMap;

use crate::ast_ext::ArgExt as _;
use crate::ast_ext::ByteStringExt as _;
use crate::ast_ext::FunctionRefExt as _;
use crate::ast_ext::NameResolveExt as _;
use crate::db::{MirDatabase, SourceFile};
use crate::flow_state::FlowState;
use crate::taint::Taint;

/// Request parameters with the taint kinds their schema rules out.
type SafeArgs = Vec<(Name, Taint)>;

/// The validated request parameters of each handler.
type HandlerArgs = FxHashMap<Name, Arc<[(Name, Taint)]>>;

/// How deep local variables and `$this->method()` results are followed to an array literal.
const MAX_RESOLVE_DEPTH: usize = 4;

/// The handler key of a method.
pub(crate) fn method_handler(class: &str, method: &str) -> String {
    format!(
        "{}::{}",
        class.trim_start_matches('\\').to_ascii_lowercase(),
        method.to_ascii_lowercase()
    )
}

/// The handler key of a function.
pub(crate) fn function_handler(fqn: &str) -> String {
    fqn.trim_start_matches('\\').to_ascii_lowercase()
}

/// The handler key of a closure or arrow function starting at `offset`.
pub(crate) fn closure_handler(offset: u32) -> String {
    format!("{{closure}}@{offset}")
}

/// Mark the request parameters the routes registered for `handler` in `file` validate.
pub(crate) fn seed_handler_args(
    ctx: &mut FlowState,
    db: &dyn MirDatabase,
    file: &str,
    handler: &str,
) {
    if !super::active(db) {
        return;
    }
    let Some(source) = db.lookup_source_file(file) else {
        return;
    };
    let handlers = file_rest_handler_args(db, source);
    let Some(args) = handlers.get(&Name::new(handler)) else {
        return;
    };
    let validated = Arc::make_mut(&mut ctx.validated_input);
    for (key, kinds) in args.iter() {
        match validated.iter_mut().find(|(k, _)| k == key) {
            Some((_, existing)) => *existing |= *kinds,
            None => validated.push((*key, *kinds)),
        }
    }
}

/// For each handler a `register_rest_route()` call in the file names, the request parameters its
/// routes validate. A handler registered several times keeps what every registration validates.
#[salsa::tracked]
pub(crate) fn file_rest_handler_args(db: &dyn MirDatabase, file: SourceFile) -> Arc<HandlerArgs> {
    let path = Arc::clone(file.path(db));
    let text = &file.text(db);
    if !text.contains("register_rest_route") {
        return Arc::default();
    }
    let version = crate::db::db_php_version(db);
    let parsed = db.batch_parse(&path, text, version).unwrap_or_else(|| {
        Arc::new(crate::recursion::parse_for_file(
            &path,
            text.as_ref(),
            version,
        ))
    });
    let mut found: FxHashMap<Name, Vec<SafeArgs>> = FxHashMap::default();
    crate::body_analysis::for_each_file_scope_decl(&parsed.program.stmts, &mut |stmt| {
        let _scope = crate::db::ns_scope::enter(db, &path, stmt.span.start);
        let resolve = |name: &str| crate::db::prefix_file_namespace(db, &path, name);
        let mut scan = |class: Option<OwnClass<'_>>, stmts: &[Stmt]| {
            let mut visitor = Registrations {
                db,
                path: &path,
                scope: Scope {
                    class,
                    locals: stmts,
                },
                found: &mut found,
            };
            for stmt in stmts {
                let _ = visitor.visit_stmt(stmt);
            }
        };
        match &stmt.kind {
            StmtKind::Function(decl) => scan(None, &decl.body.stmts),
            StmtKind::Class(decl) => {
                let Some(name) = decl.name.as_ref().and_then(|n| n.as_str()) else {
                    return;
                };
                let class = resolve(name);
                for member in decl.body.members.iter() {
                    if let ClassMemberKind::Method(m) = &member.kind {
                        if let Some(body) = &m.body {
                            let own = OwnClass {
                                name: &class,
                                members: &decl.body.members,
                                is_final: decl.modifiers.is_final,
                            };
                            scan(Some(own), &body.stmts);
                        }
                    }
                }
            }
            StmtKind::Trait(_) | StmtKind::Interface(_) | StmtKind::Enum(_) => {}
            _ => scan(None, std::slice::from_ref(stmt)),
        }
    });
    let out = found
        .into_iter()
        .filter_map(|(handler, registrations)| {
            let mut registrations = registrations.into_iter();
            let mut common = registrations.next()?;
            for other in registrations {
                common.retain_mut(|(key, kinds)| {
                    let Some((_, theirs)) = other.iter().find(|(k, _)| k == key) else {
                        return false;
                    };
                    *kinds = kinds.intersection(*theirs);
                    true
                });
            }
            common.retain(|(_, kinds)| !kinds.is_empty());
            (!common.is_empty()).then(|| (handler, Arc::from(common)))
        })
        .collect();
    Arc::new(out)
}

/// What names in a body resolve against: the enclosing class's methods and the body's own
/// statements, whose plain assignments give local arrays.
#[derive(Clone, Copy)]
struct Scope<'a> {
    class: Option<OwnClass<'a>>,
    locals: &'a [Stmt],
}

#[derive(Clone, Copy)]
struct OwnClass<'a> {
    name: &'a str,
    members: &'a [ClassMember],
    is_final: bool,
}

struct Registrations<'a, 'f> {
    db: &'a dyn MirDatabase,
    path: &'a str,
    scope: Scope<'a>,
    found: &'f mut FxHashMap<Name, Vec<SafeArgs>>,
}

impl OwnedVisitor for Registrations<'_, '_> {
    type Break = ();

    fn visit_stmt(&mut self, stmt: &Stmt) -> ControlFlow<()> {
        match &stmt.kind {
            StmtKind::Function(_) | StmtKind::Class(_) => ControlFlow::Continue(()),
            _ => crate::recursion::walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        if let ExprKind::FunctionCall(fc) = &expr.kind {
            let registers = fc
                .name
                .kind
                .function_ref(self.db, self.path)
                .is_some_and(|name| {
                    name.global
                        .unwrap_or(&name.qualified)
                        .eq_ignore_ascii_case("register_rest_route")
                });
            if registers {
                self.register(&fc.args);
            }
        }
        crate::recursion::walk_expr(self, expr)
    }
}

impl Registrations<'_, '_> {
    fn register(&mut self, args: &[Arg]) {
        let Some(options) = args
            .get(2)
            .filter(|a| a.name.is_none() && !a.unpack())
            .and_then(|a| a.value())
            .and_then(|o| resolve_array(o, self.scope, 0))
        else {
            return;
        };
        let single = entry(options.0, "callback").is_some();
        let common = match entry(options.0, "args") {
            None => Some(Vec::new()),
            Some(args) => args_schema(args, options.1),
        };
        let endpoints: Vec<(&Expr, Scope<'_>)> = if single {
            vec![options]
        } else {
            let ExprKind::Array(items) = &options.0.kind else {
                return;
            };
            items
                .iter()
                .filter(|item| {
                    !matches!(
                        item.key.as_ref().map(|k| &k.kind),
                        Some(ExprKind::String(_))
                    )
                })
                .filter_map(|item| resolve_array(item.value(), options.1, 0))
                .collect()
        };
        for (endpoint, scope) in endpoints {
            let Some(handler) = entry(endpoint, "callback")
                .and_then(|callback| handler_key(callback, scope, self.db, self.path))
            else {
                continue;
            };
            let own = match (single, entry(endpoint, "args")) {
                (true, _) | (false, None) => Some(Vec::new()),
                (false, Some(args)) => args_schema(args, scope),
            };
            // `array_merge()` of the route's common args with the endpoint's: an endpoint's
            // unknown args may replace any common one.
            let safe = match (&common, own) {
                (Some(common), Some(own)) => {
                    let mut merged: SafeArgs = common
                        .iter()
                        .filter(|(key, _)| !own.iter().any(|(k, _)| k == key))
                        .copied()
                        .collect();
                    merged.extend(own);
                    merged
                }
                _ => Vec::new(),
            };
            self.found
                .entry(Name::new(&handler))
                .or_default()
                .push(safe);
        }
    }
}

/// The handler a route's `callback` names.
fn handler_key(
    callback: &Expr,
    scope: Scope<'_>,
    db: &dyn MirDatabase,
    path: &str,
) -> Option<String> {
    let own_class = || scope.class.map(|class| class.name.to_string());
    match &crate::taint::unwrap_parens(callback).kind {
        ExprKind::String(s) => Some(match s.as_str().split_once("::") {
            Some((class, method)) => method_handler(class, method),
            None => function_handler(s.as_str()),
        }),
        ExprKind::Array(items) if items.len() == 2 && items.iter().all(|i| i.key.is_none()) => {
            let ExprKind::String(method) = &items[1].value().kind else {
                return None;
            };
            let class = match &items[0].value().kind {
                ExprKind::Variable(v) if v.as_ref() == "this" => own_class()?,
                ExprKind::String(class) => class.as_str().to_string(),
                ExprKind::ClassConstAccess(cca) if matches!(&cca.member.kind, ExprKind::Identifier(m) if m.eq_ignore_ascii_case("class")) =>
                {
                    let name = cca.class.kind.resolve_name_ref(db, path)?;
                    match name.to_ascii_lowercase().as_str() {
                        "self" | "static" => own_class()?,
                        "parent" => return None,
                        _ => name.to_string(),
                    }
                }
                ExprKind::MagicConst(php_ast::ast::MagicConstKind::Class) => own_class()?,
                _ => return None,
            };
            Some(method_handler(&class, method.as_str()))
        }
        ExprKind::Closure(_) | ExprKind::ArrowFunction(_) => {
            Some(closure_handler(callback.span.start))
        }
        _ => None,
    }
}

/// The schemas of an `args` array, or `None` when its keys aren't all known.
fn args_schema(args: &Expr, scope: Scope<'_>) -> Option<SafeArgs> {
    let (array, scope) = resolve_array(args, scope, 0)?;
    let ExprKind::Array(items) = &array.kind else {
        return None;
    };
    let mut out: SafeArgs = Vec::new();
    for item in items.iter() {
        let Some(ExprKind::String(key)) = item.key.as_ref().map(|k| &k.kind) else {
            return None;
        };
        if item.is_spread() {
            return None;
        }
        let key = Name::new(key.as_str());
        out.retain(|(k, _)| *k != key);
        let kinds = resolve_array(item.value(), scope, 0)
            .map_or(Taint::NONE, |(spec, _)| parameter_safe_kinds(spec));
        out.push((key, kinds));
    }
    Some(out)
}

/// What WordPress's handling of one parameter rules out: its `sanitize_callback` (by default
/// `rest_parse_request_arg()` once it has a `type`) and its `validate_callback`.
fn parameter_safe_kinds(spec: &Expr) -> Taint {
    let has_type = entry(spec, "type").is_some();
    let callback_name = |key: &str| -> Option<Option<String>> {
        entry(spec, key).map(|cb| match &cb.kind {
            ExprKind::String(name) => {
                Some(name.as_str().trim_start_matches('\\').to_ascii_lowercase())
            }
            _ => None,
        })
    };
    let sanitized = match callback_name("sanitize_callback") {
        None if has_type => validated_kinds(spec) | sanitized_kinds(spec),
        None | Some(None) => Taint::NONE,
        Some(Some(name)) => match name.as_str() {
            "rest_parse_request_arg" => validated_kinds(spec) | sanitized_kinds(spec),
            "rest_sanitize_request_arg" => sanitized_kinds(spec),
            name => sanitizer_kinds(name),
        },
    };
    let validated = match callback_name("validate_callback") {
        Some(Some(name))
            if matches!(
                name.as_str(),
                "rest_validate_request_arg" | "rest_parse_request_arg"
            ) =>
        {
            validated_kinds(spec)
        }
        _ => Taint::NONE,
    };
    sanitized | validated
}

/// What a sanitizing function named as a `sanitize_callback` removes.
fn sanitizer_kinds(name: &str) -> Taint {
    match name {
        "absint"
        | "intval"
        | "floatval"
        | "boolval"
        | "rest_sanitize_boolean"
        | "wp_parse_id_list"
        | "sanitize_hex_color"
        | "sanitize_hex_color_no_hash" => Taint::ALL,
        "wp_parse_slug_list" => Taint::ALL.without(Taint::CALLABLE),
        name => super::sanitizer_kinds(name).unwrap_or(Taint::NONE),
    }
}

/// The schema's `type` names, lowercased; empty without a literal `type`.
fn schema_types(spec: &Expr) -> Vec<String> {
    let lower = |e: &Expr| match &e.kind {
        ExprKind::String(s) => Some(s.as_str().to_ascii_lowercase()),
        _ => None,
    };
    match entry(spec, "type") {
        Some(Expr {
            kind: ExprKind::Array(items),
            ..
        }) => items
            .iter()
            .map(|i| lower(i.value()))
            .collect::<Option<_>>()
            .unwrap_or_default(),
        Some(single) => lower(single).into_iter().collect(),
        None => Vec::new(),
    }
}

fn scalar_types_only(types: &[String]) -> bool {
    !types.is_empty()
        && types
            .iter()
            .all(|t| matches!(t.as_str(), "integer" | "number" | "boolean" | "null"))
}

/// The array schema's literal `items` schema.
fn items_schema<'e>(spec: &'e Expr, types: &[String]) -> Option<&'e Expr> {
    (types.len() == 1 && types[0] == "array")
        .then(|| entry(spec, "items"))
        .flatten()
        .filter(|items| matches!(items.kind, ExprKind::Array(_)))
}

fn format(spec: &Expr) -> Option<String> {
    match &entry(spec, "format")?.kind {
        ExprKind::String(s) => Some(s.as_str().to_ascii_lowercase()),
        _ => None,
    }
}

/// What `rest_validate_value_from_schema()` accepting the value rules out.
fn validated_kinds(spec: &Expr) -> Taint {
    if matches!(
        entry(spec, "enum").map(|e| &e.kind),
        Some(ExprKind::Array(_))
    ) {
        return Taint::ALL;
    }
    let types = schema_types(spec);
    if scalar_types_only(&types) {
        return Taint::ALL;
    }
    if let Some(items) = items_schema(spec, &types) {
        return validated_kinds(items);
    }
    let string = types.is_empty() || types.iter().any(|t| t == "string");
    match format(spec).filter(|_| string).as_deref() {
        Some("date-time" | "uuid" | "hex-color" | "ip") => Taint::ALL,
        // `is_email()` allows no whitespace, `<`, `>` or quotes but `'`.
        Some("email") => Taint::HEADER | Taint::COOKIE,
        _ => Taint::NONE,
    }
}

/// What `rest_sanitize_value_from_schema()` removes.
fn sanitized_kinds(spec: &Expr) -> Taint {
    let types = schema_types(spec);
    if scalar_types_only(&types) {
        return Taint::ALL;
    }
    if let Some(items) = items_schema(spec, &types) {
        return sanitized_kinds(items);
    }
    if !types.iter().any(|t| t == "string") {
        return Taint::NONE;
    }
    match format(spec).as_deref() {
        Some("hex-color") => Taint::ALL,
        Some("email") => sanitizer_kinds("sanitize_email"),
        Some("uri") => sanitizer_kinds("esc_url_raw"),
        Some("text-field") => sanitizer_kinds("sanitize_text_field"),
        Some("textarea-field") => sanitizer_kinds("sanitize_textarea_field"),
        _ => Taint::NONE,
    }
}

/// The value under a literal string key of an array literal; the last one wins.
fn entry<'e>(array: &'e Expr, key: &str) -> Option<&'e Expr> {
    let ExprKind::Array(items) = &array.kind else {
        return None;
    };
    items.iter().rev().find_map(|item| {
        matches!(item.key.as_ref().map(|k| &k.kind), Some(ExprKind::String(k)) if k.as_str() == key)
            .then(|| item.value())
    })
}

/// The array literal an expression evaluates to: a literal, a local variable assigned one array
/// and written nowhere else, or the single `return` of a method of the enclosing class.
fn resolve_array<'a>(
    expr: &'a Expr,
    scope: Scope<'a>,
    depth: usize,
) -> Option<(&'a Expr, Scope<'a>)> {
    if depth > MAX_RESOLVE_DEPTH {
        return None;
    }
    match &expr.kind {
        ExprKind::Parenthesized(inner) => resolve_array(inner, scope, depth),
        ExprKind::Array(_) => Some((expr, scope)),
        ExprKind::Variable(var) if var.as_ref() != "this" => {
            let value = sole_assignment(var, scope.locals)?;
            resolve_array(value, scope, depth + 1)
        }
        ExprKind::MethodCall(mc) if matches!(&mc.object.kind, ExprKind::Variable(v) if v.as_ref() == "this") => {
            own_method_return(&mc.method, scope, depth)
        }
        _ => None,
    }
}

/// What a method of the enclosing class declared in this file returns, when its body ends in
/// its only `return`.
fn own_method_return<'a>(
    method: &Expr,
    scope: Scope<'a>,
    depth: usize,
) -> Option<(&'a Expr, Scope<'a>)> {
    let ExprKind::Identifier(method) = &method.kind else {
        return None;
    };
    let class = scope.class?;
    let body = class.members.iter().find_map(|member| match &member.kind {
        // A subclass may override what `$this->method()` calls.
        ClassMemberKind::Method(m)
            if m.name
                .as_str()
                .is_some_and(|n| n.eq_ignore_ascii_case(method))
                && (class.is_final
                    || m.modifiers.is_final
                    || m.modifiers.visibility == Some(php_ast::ast::Visibility::Private)) =>
        {
            m.body.as_ref()
        }
        _ => None,
    })?;
    let mut returns = ReturnCount(0);
    let _ = crate::recursion::walk_block(&mut returns, body);
    let Some(Stmt {
        kind: StmtKind::Return(Some(value)),
        ..
    }) = body.stmts.last()
    else {
        return None;
    };
    if returns.0 != 1 {
        return None;
    }
    resolve_array(
        value,
        Scope {
            class: Some(class),
            locals: &body.stmts,
        },
        depth + 1,
    )
}

struct ReturnCount(usize);

impl OwnedVisitor for ReturnCount {
    type Break = ();

    fn visit_stmt(&mut self, stmt: &Stmt) -> ControlFlow<()> {
        match &stmt.kind {
            StmtKind::Return(_) => {
                self.0 += 1;
                ControlFlow::Continue(())
            }
            StmtKind::Function(_) | StmtKind::Class(_) => ControlFlow::Continue(()),
            _ => crate::recursion::walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        match &expr.kind {
            ExprKind::Closure(_) | ExprKind::ArrowFunction(_) => ControlFlow::Continue(()),
            _ => crate::recursion::walk_expr(self, expr),
        }
    }
}

/// The value of the only write to local `$var` in the body, when that write is a plain
/// `$var = ...` statement of the body itself.
fn sole_assignment<'a>(var: &str, stmts: &'a [Stmt]) -> Option<&'a Expr> {
    let mut writes = VarWrites { var, count: 0 };
    for stmt in stmts {
        let _ = writes.visit_stmt(stmt);
    }
    if writes.count != 1 {
        return None;
    }
    stmts.iter().find_map(|stmt| match &stmt.kind {
        StmtKind::Expression(e) => match &e.kind {
            ExprKind::Assign(a)
                if a.op == AssignOp::Assign
                    && !a.by_ref
                    && matches!(&a.target.kind, ExprKind::Variable(v) if v.as_ref() == var) =>
            {
                Some(&a.value)
            }
            _ => None,
        },
        _ => None,
    })
}

/// Counts what may change local `$var`: assignments to it or into it, references to it,
/// `unset()`, `global`, `static`, `foreach` targets and `compact`/`extract`-style access.
struct VarWrites<'v> {
    var: &'v str,
    count: usize,
}

impl VarWrites<'_> {
    fn is_var_base(&self, target: &Expr) -> bool {
        match &target.kind {
            ExprKind::Variable(v) => v.as_ref() == self.var,
            ExprKind::ArrayAccess(aa) => self.is_var_base(&aa.array),
            ExprKind::PropertyAccess(pa) => self.is_var_base(&pa.object),
            ExprKind::Array(items) => items.iter().any(|i| self.is_var_base(i.value())),
            ExprKind::Parenthesized(inner) => self.is_var_base(inner),
            _ => false,
        }
    }
}

impl OwnedVisitor for VarWrites<'_> {
    type Break = ();

    fn visit_stmt(&mut self, stmt: &Stmt) -> ControlFlow<()> {
        match &stmt.kind {
            StmtKind::Function(_) | StmtKind::Class(_) => ControlFlow::Continue(()),
            StmtKind::Global(_)
            | StmtKind::StaticVar(_)
            | StmtKind::Unset(_)
            | StmtKind::Foreach(_) => {
                // Any of these may bind or drop the variable; counting it twice rules it out.
                self.count += 2;
                crate::recursion::walk_stmt(self, stmt)
            }
            _ => crate::recursion::walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        match &expr.kind {
            ExprKind::Assign(a) => {
                if self.is_var_base(&a.target) || (a.by_ref && self.is_var_base(&a.value)) {
                    self.count += 1;
                }
            }
            ExprKind::FunctionCall(_) | ExprKind::MethodCall(_) | ExprKind::StaticMethodCall(_) => {
                // A by-reference argument or `extract()` may write it.
                let args: &[Arg] = match &expr.kind {
                    ExprKind::FunctionCall(fc) if callee_named(&fc.name, "register_rest_route") => {
                        &[]
                    }
                    ExprKind::FunctionCall(fc) => &fc.args,
                    ExprKind::MethodCall(mc) => &mc.args,
                    ExprKind::StaticMethodCall(sc) => &sc.args,
                    _ => &[],
                };
                if args
                    .iter()
                    .any(|a| a.value().is_some_and(|v| self.is_var_base(v)))
                    || matches!(&expr.kind, ExprKind::FunctionCall(fc)
                        if callee_named(&fc.name, "extract") || callee_named(&fc.name, "parse_str"))
                {
                    self.count += 2;
                }
            }
            ExprKind::Closure(c) => {
                if c.use_vars
                    .iter()
                    .any(|u| u.by_ref && u.name.as_str() == Some(self.var))
                {
                    self.count += 2;
                }
                return ControlFlow::Continue(());
            }
            _ => {}
        }
        crate::recursion::walk_expr(self, expr)
    }
}

/// Whether a call's name is `name`, unqualified or global.
fn callee_named(callee: &Expr, name: &str) -> bool {
    match &callee.kind {
        ExprKind::Name(n) => n
            .to_string_repr()
            .trim_start_matches('\\')
            .eq_ignore_ascii_case(name),
        ExprKind::Identifier(n) => n.eq_ignore_ascii_case(name),
        _ => false,
    }
}
