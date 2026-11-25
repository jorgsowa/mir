//! Laravel and Symfony controller actions that change a record the URL picks without checking
//! that the user may change it: insecure direct object references.

use std::ops::ControlFlow;

use php_ast::owned::visitor::OwnedVisitor;
use php_ast::owned::{
    Attribute, ClassDecl, ClassMemberKind, Expr, ExprKind, MethodDecl, Stmt, StmtKind,
};
use rustc_hash::FxHashSet;

use crate::ast_ext::NameBareExt as _;
use crate::db::MirDatabase;

/// Attributes that restrict who may run an action.
const AUTHORIZING_ATTRIBUTES: &[&str] = &[
    "Symfony\\Component\\Security\\Http\\Attribute\\IsGranted",
    "Sensio\\Bundle\\FrameworkExtraBundle\\Configuration\\IsGranted",
    "Sensio\\Bundle\\FrameworkExtraBundle\\Configuration\\Security",
    "Illuminate\\Routing\\Attributes\\Controllers\\Authorize",
    "Illuminate\\Routing\\Attributes\\Controllers\\Middleware",
];

/// Parameter attributes that inject the signed-in user, not a record the URL picks.
const CURRENT_USER_ATTRIBUTES: &[&str] = &[
    "Symfony\\Component\\Security\\Http\\Attribute\\CurrentUser",
    "Illuminate\\Container\\Attributes\\CurrentUser",
    "Illuminate\\Container\\Attributes\\Authenticated",
];

/// Calls that check what the user may do, or read who the user is: an action that looks at the
/// current user is taken to scope the record to them.
const ACCESS_CHECKS: &[&str] = &[
    "authorize",
    "authorizeforuser",
    "authorizeresource",
    "can",
    "cannot",
    "cant",
    "allows",
    "denies",
    "check",
    "inspect",
    "isgranted",
    "denyaccessunlessgranted",
    "getuser",
    "user",
    "id",
    "auth",
    "abort_if",
    "abort_unless",
    "middleware",
];

/// Calls that load a record by its key.
const LOADERS: &[&str] = &[
    "find",
    "findorfail",
    "findornew",
    "findmany",
    "firstorfail",
    "findoneby",
    "findby",
    "where",
    "wherekey",
];

/// Calls that change or delete a record. Counter bumps (`increment('views')`) aren't: a read
/// action records them for any visitor.
const WRITERS: &[&str] = &[
    "save",
    "update",
    "delete",
    "forcedelete",
    "destroy",
    "remove",
    "persist",
    "flush",
    "fill",
    "attach",
    "detach",
    "sync",
];

/// Report each action of controller `decl` that writes a record the URL picks without an
/// authorization check.
pub(crate) fn check_controller(
    decl: &ClassDecl,
    fqcn: &str,
    db: &dyn MirDatabase,
    file: &str,
    mut emit: impl FnMut(&MethodDecl, String),
) {
    if has_authorizing_attribute(&decl.attributes, db, file) || class_authorizes(decl) {
        return;
    }
    for member in decl.body.members.iter() {
        let ClassMemberKind::Method(method) = &member.kind else {
            continue;
        };
        let Some(body) = &method.body else {
            continue;
        };
        if !crate::taint::is_route_action(method, fqcn, db, file)
            || has_authorizing_attribute(&method.attributes, db, file)
            || method
                .params
                .iter()
                .any(|p| param_class(p, db, file).is_some_and(|c| is_authorizing_request(db, &c)))
        {
            continue;
        }
        let route_params = route_key_params(&method.params);
        let bound_record = method.params.iter().any(|p| {
            !has_attribute(&p.attributes, CURRENT_USER_ATTRIBUTES, db, file)
                && param_class(p, db, file).is_some_and(|c| is_record_class(db, &c))
        });
        let mut scan = Scan {
            route_params: &route_params,
            loads_by_route_param: false,
            writes: false,
            checks_access: false,
        };
        for stmt in body.stmts.iter() {
            let _ = scan.visit_stmt(stmt);
        }
        if (bound_record || scan.loads_by_route_param) && scan.writes && !scan.checks_access {
            let name = method.name.as_str().unwrap_or_default();
            emit(method, format!("{fqcn}::{name}()"));
        }
    }
}

fn has_authorizing_attribute(attributes: &[Attribute], db: &dyn MirDatabase, file: &str) -> bool {
    has_attribute(attributes, AUTHORIZING_ATTRIBUTES, db, file)
}

fn has_attribute(
    attributes: &[Attribute],
    names: &[&str],
    db: &dyn MirDatabase,
    file: &str,
) -> bool {
    attributes.iter().any(|attr| {
        let name = crate::ast_ext::resolve_ast_name(&attr.name, db, file);
        names
            .iter()
            .any(|a| name.trim_start_matches('\\').eq_ignore_ascii_case(a))
    })
}

/// Parameters the router can fill with a record key from the URL: text and `int` parameters.
fn route_key_params(params: &[php_ast::owned::Param]) -> FxHashSet<&str> {
    use php_ast::ast::BuiltinType;
    use php_ast::owned::{TypeHint, TypeHintKind};
    fn key(hint: &TypeHint) -> bool {
        match &hint.kind {
            TypeHintKind::Keyword(
                BuiltinType::String | BuiltinType::Mixed | BuiltinType::Int,
                _,
            ) => true,
            TypeHintKind::Nullable(inner) => key(inner),
            _ => false,
        }
    }
    params
        .iter()
        .filter(|p| !p.variadic && p.type_hint.as_ref().is_none_or(key))
        .filter_map(|p| p.name.as_str())
        .collect()
}

/// A constructor registering middleware or a resource policy, or a static `middleware()`
/// list: what they require isn't known here, so the class counts as checked.
fn class_authorizes(decl: &ClassDecl) -> bool {
    decl.body.members.iter().any(|member| {
        let ClassMemberKind::Method(method) = &member.kind else {
            return false;
        };
        let name = method.name.as_str().unwrap_or_default();
        if name.eq_ignore_ascii_case("middleware") && method.modifiers.is_static {
            return true;
        }
        if !name.eq_ignore_ascii_case("__construct") {
            return false;
        }
        let Some(body) = &method.body else {
            return false;
        };
        let empty = FxHashSet::default();
        let mut scan = Scan {
            route_params: &empty,
            loads_by_route_param: false,
            writes: false,
            checks_access: false,
        };
        for stmt in body.stmts.iter() {
            let _ = scan.visit_stmt(stmt);
        }
        scan.checks_access
    })
}

fn param_class(param: &php_ast::owned::Param, db: &dyn MirDatabase, file: &str) -> Option<String> {
    let name = param
        .type_hint
        .as_ref()
        .and_then(crate::taint::named_type)?;
    Some(
        crate::ast_ext::resolve_ast_name(name, db, file)
            .trim_start_matches('\\')
            .to_string(),
    )
}

/// An Eloquent model, filled from the URL by route model binding, or a Doctrine entity, filled
/// by Symfony's entity value resolver.
fn is_record_class(db: &dyn MirDatabase, class: &str) -> bool {
    crate::db::extends_or_implements(db, class, "Illuminate\\Database\\Eloquent\\Model")
        || class.contains("\\Entity\\")
}

/// A form request whose `authorize()` does more than `return true`.
fn is_authorizing_request(db: &dyn MirDatabase, class: &str) -> bool {
    const FORM_REQUEST: &str = "Illuminate\\Foundation\\Http\\FormRequest";
    if !crate::db::extends_or_implements(db, class, FORM_REQUEST) {
        return false;
    }
    let here = crate::db::Fqcn::from_str(db, class);
    let Some((owner, method)) = crate::db::find_method_respecting_precedence(db, here, "authorize")
    else {
        return false;
    };
    !owner.eq_ignore_ascii_case(FORM_REQUEST)
        && !method
            .return_type
            .as_deref()
            .is_some_and(|ty| matches!(ty.types.as_slice(), [mir_types::Atomic::TTrue]))
}

struct Scan<'a> {
    route_params: &'a FxHashSet<&'a str>,
    loads_by_route_param: bool,
    writes: bool,
    checks_access: bool,
}

impl Scan<'_> {
    fn call(&mut self, name: &str, args: &[php_ast::owned::Arg]) {
        let lower = name.to_ascii_lowercase();
        if ACCESS_CHECKS.contains(&lower.as_str()) {
            self.checks_access = true;
        }
        if WRITERS.contains(&lower.as_str()) {
            self.writes = true;
        }
        if LOADERS.contains(&lower.as_str())
            && args.iter().filter_map(|a| a.value()).any(|v| {
                matches!(&v.kind, ExprKind::Variable(var) if self.route_params.contains(var.as_ref()))
            })
        {
            self.loads_by_route_param = true;
        }
    }
}

impl OwnedVisitor for Scan<'_> {
    type Break = ();

    fn visit_stmt(&mut self, stmt: &Stmt) -> ControlFlow<()> {
        match &stmt.kind {
            StmtKind::Function(_) | StmtKind::Class(_) => ControlFlow::Continue(()),
            _ => crate::recursion::walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        match &expr.kind {
            ExprKind::FunctionCall(fc) => {
                if let Some(name) = fc.name.kind.name_bare() {
                    self.call(name.trim_start_matches('\\'), &fc.args);
                }
            }
            ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) => {
                if let ExprKind::Identifier(name) = &mc.method.kind {
                    self.call(name, &mc.args);
                }
            }
            ExprKind::StaticMethodCall(smc) => {
                if let ExprKind::Identifier(name) = &smc.method.kind {
                    self.call(name, &smc.args);
                }
                // `Auth::`, `Gate::` and `Security` facades answer who the user is.
                if smc.class.kind.name_bare().is_some_and(|class| {
                    let short = class.rsplit('\\').next().unwrap_or(class);
                    ["Auth", "Gate"]
                        .iter()
                        .any(|f| short.eq_ignore_ascii_case(f))
                }) {
                    self.checks_access = true;
                }
            }
            _ => {}
        }
        crate::recursion::walk_expr(self, expr)
    }
}
