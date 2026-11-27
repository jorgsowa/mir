//! Laravel's global helpers and route facade. Its request classes are matched by class, so they
//! live with the other request sources.

use php_ast::owned::Arg;

use super::Framework;
use crate::db::MirDatabase;
use crate::taint::Taint;

pub(crate) fn active(db: &dyn MirDatabase) -> bool {
    super::active(db, Framework::Laravel)
}

/// `e()` escapes HTML.
pub(crate) fn sanitized_kinds(db: &dyn MirDatabase, fn_name_lower: &str) -> Option<Taint> {
    (fn_name_lower == "e" && active(db)).then_some(Taint::HTML)
}

/// `request('q')` reads input; `request()` returns the request object. `old('q')` reads input
/// flashed to the session by the previous request.
pub(crate) fn is_request_helper_source(
    db: &dyn MirDatabase,
    fn_name_lower: &str,
    args: &[Arg],
) -> bool {
    ((fn_name_lower == "request" && !args.is_empty()) || fn_name_lower == "old") && active(db)
}

/// What a helper returns when called with no arguments, in Laravel versions whose docblock
/// declares the union of both forms: `redirect()` is the redirector, `redirect($to)` a response.
pub(crate) fn helper_without_arguments(
    db: &dyn MirDatabase,
    fn_name_lower: &str,
    declared: &mir_types::Type,
) -> Option<mir_types::Type> {
    let class = match fn_name_lower {
        "redirect" => "Illuminate\\Routing\\Redirector",
        "response" => "Illuminate\\Contracts\\Routing\\ResponseFactory",
        "view" => "Illuminate\\Contracts\\View\\Factory",
        _ => return None,
    };
    let member = declared.types.iter().find(|a| {
        a.named_object_fqcn()
            .is_some_and(|f| f.trim_start_matches('\\').eq_ignore_ascii_case(class))
    })?;
    (declared.types.len() > 1 && active(db)).then(|| mir_types::Type::single(member.clone()))
}

const ROUTE_FACADES: &[&str] = &["Illuminate\\Support\\Facades\\Route", "Route"];

/// Whether `Class::method` registers a route whose closure takes URL parameters.
pub(crate) fn is_route_registration(db: &dyn MirDatabase, class: &str, method_lower: &str) -> bool {
    matches!(
        method_lower,
        "get" | "post" | "put" | "patch" | "delete" | "options" | "any" | "match"
    ) && ROUTE_FACADES
        .iter()
        .any(|facade| class.trim_start_matches('\\').eq_ignore_ascii_case(facade))
        && active(db)
}

/// The class a default alias of Laravel's `AliasLoader` names, as in `use DB;` or `\Route::get()`.
fn default_alias_target(name: &str) -> Option<&'static str> {
    const ALIASES: &[(&str, &str)] = &[
        ("App", "Illuminate\\Support\\Facades\\App"),
        ("Arr", "Illuminate\\Support\\Arr"),
        ("Artisan", "Illuminate\\Support\\Facades\\Artisan"),
        ("Auth", "Illuminate\\Support\\Facades\\Auth"),
        ("Blade", "Illuminate\\Support\\Facades\\Blade"),
        ("Broadcast", "Illuminate\\Support\\Facades\\Broadcast"),
        ("Bus", "Illuminate\\Support\\Facades\\Bus"),
        ("Cache", "Illuminate\\Support\\Facades\\Cache"),
        ("Config", "Illuminate\\Support\\Facades\\Config"),
        ("Cookie", "Illuminate\\Support\\Facades\\Cookie"),
        ("Crypt", "Illuminate\\Support\\Facades\\Crypt"),
        ("Date", "Illuminate\\Support\\Facades\\Date"),
        ("DB", "Illuminate\\Support\\Facades\\DB"),
        ("Eloquent", "Illuminate\\Database\\Eloquent\\Model"),
        ("Event", "Illuminate\\Support\\Facades\\Event"),
        ("File", "Illuminate\\Support\\Facades\\File"),
        ("Gate", "Illuminate\\Support\\Facades\\Gate"),
        ("Hash", "Illuminate\\Support\\Facades\\Hash"),
        ("Http", "Illuminate\\Support\\Facades\\Http"),
        ("Js", "Illuminate\\Support\\Js"),
        ("Lang", "Illuminate\\Support\\Facades\\Lang"),
        ("Log", "Illuminate\\Support\\Facades\\Log"),
        ("Mail", "Illuminate\\Support\\Facades\\Mail"),
        ("Notification", "Illuminate\\Support\\Facades\\Notification"),
        ("Number", "Illuminate\\Support\\Number"),
        ("Password", "Illuminate\\Support\\Facades\\Password"),
        ("Process", "Illuminate\\Support\\Facades\\Process"),
        ("Queue", "Illuminate\\Support\\Facades\\Queue"),
        ("RateLimiter", "Illuminate\\Support\\Facades\\RateLimiter"),
        ("Redirect", "Illuminate\\Support\\Facades\\Redirect"),
        ("Request", "Illuminate\\Support\\Facades\\Request"),
        ("Response", "Illuminate\\Support\\Facades\\Response"),
        ("Route", "Illuminate\\Support\\Facades\\Route"),
        ("Schema", "Illuminate\\Support\\Facades\\Schema"),
        ("Session", "Illuminate\\Support\\Facades\\Session"),
        ("Storage", "Illuminate\\Support\\Facades\\Storage"),
        ("Str", "Illuminate\\Support\\Str"),
        ("URL", "Illuminate\\Support\\Facades\\URL"),
        ("Validator", "Illuminate\\Support\\Facades\\Validator"),
        ("View", "Illuminate\\Support\\Facades\\View"),
        ("Vite", "Illuminate\\Support\\Facades\\Vite"),
    ];
    ALIASES
        .iter()
        .find(|(alias, _)| alias.eq_ignore_ascii_case(name))
        .map(|(_, target)| *target)
}

/// The class a global name that no class declares stands for in a Laravel app: `DB` is
/// `Illuminate\Support\Facades\DB`.
pub(crate) fn resolve_alias(db: &dyn MirDatabase, name: &str) -> Option<&'static str> {
    let target = default_alias_target(name)?;
    (active(db) && !crate::db::class_exists(db, name) && crate::db::class_exists(db, target))
        .then_some(target)
}

/// The class a default alias names, whether or not the workspace is a Laravel app, so lazy
/// loading can bring the facade in before resolution asks for it.
pub(crate) fn alias_target_to_load(name: &str) -> Option<&'static str> {
    default_alias_target(name.trim_start_matches('\\'))
}

pub(crate) const ELOQUENT_BUILDER: &str = "Illuminate\\Database\\Eloquent\\Builder";

/// Whether `expr` is an Eloquent builder a model's static call starts, followed by chainable
/// builder calls: `User::where('a', 1)->orderBy('b')`. A model forwards static calls it doesn't
/// declare to a new builder, so these are typed `mixed`; only sinks look through them.
pub(crate) fn is_model_builder_chain(
    expr: &php_ast::owned::Expr,
    ctx: &crate::flow_state::FlowState,
    db: &dyn MirDatabase,
    file: &str,
) -> bool {
    use crate::ast_ext::NameResolveExt as _;
    use php_ast::owned::ExprKind;
    let method_lower = |method: &php_ast::owned::Expr| match &method.kind {
        ExprKind::Identifier(m) => Some(crate::util::php_ident_lowercase(m.as_ref())),
        _ => None,
    };
    match &expr.kind {
        ExprKind::Parenthesized(inner) => is_model_builder_chain(inner, ctx, db, file),
        ExprKind::MethodCall(mc) => {
            method_lower(&mc.method).is_some_and(|m| builder_method_chains(db, &m))
                && is_model_builder_chain(&mc.object, ctx, db, file)
        }
        ExprKind::StaticMethodCall(smc) => {
            let Some(method) = method_lower(&smc.method) else {
                return false;
            };
            let Some(class) = smc.class.kind.resolve_name_ref(db, file) else {
                return false;
            };
            let class = match class.as_str() {
                "self" | "static" => match ctx.self_fqcn.as_deref() {
                    Some(own) => own.to_string(),
                    None => return false,
                },
                _ => class,
            };
            crate::db::extends_or_implements(db, &class, "Illuminate\\Database\\Eloquent\\Model")
                && crate::db::find_method_in_chain(
                    db,
                    crate::db::Fqcn::from_str(db, &class),
                    &method,
                )
                .is_none()
                && builder_method_chains(db, &method)
        }
        _ => false,
    }
}

const ELOQUENT_RELATION: &str = "Illuminate\\Database\\Eloquent\\Relations\\Relation";

/// `$builder->published()` calls the model's local scope `scopePublished()` (or a
/// `#[Scope]` method `published()`), which returns the builder: `Builder<Post>` or a relation
/// whose related model is `Post`. `None` when `method` isn't a scope of that model.
pub(crate) fn local_scope_return(
    db: &dyn MirDatabase,
    receiver: &str,
    type_params: &[mir_types::Type],
    method: &str,
) -> Option<mir_types::Type> {
    let model = type_params.first()?.types.iter().find_map(|a| match a {
        mir_types::Atomic::TNamedObject { fqcn, .. } => Some(*fqcn),
        _ => None,
    })?;
    if crate::db::has_method_in_chain(db, receiver, method)
        || (!crate::db::extends_or_implements(db, receiver, ELOQUENT_BUILDER)
            && !crate::db::extends_or_implements(db, receiver, ELOQUENT_RELATION))
    {
        return None;
    }
    let model_fqcn = crate::db::Fqcn::from_str(db, model.as_str());
    let mut chars = method.chars();
    let first = chars.next()?;
    let prefixed = format!("scope{}{}", first.to_ascii_uppercase(), chars.as_str());
    let is_scope = crate::db::find_method_in_chain(db, model_fqcn, &prefixed)
        .is_some_and(|(_, m)| !m.is_static)
        || crate::db::find_method_in_chain(db, model_fqcn, method).is_some_and(|(_, m)| {
            !m.is_static
                && m.params
                    .first()
                    .and_then(|p| p.ty.as_deref())
                    .is_some_and(|ty| {
                        ty.types.iter().any(|a| {
                            a.named_object_fqcn().is_some_and(|f| {
                                crate::db::extends_or_implements(db, f, ELOQUENT_BUILDER)
                            })
                        })
                    })
        });
    is_scope.then(|| {
        mir_types::Type::single(mir_types::Atomic::TNamedObject {
            fqcn: mir_types::Name::from(receiver),
            type_params: type_params.to_vec().into(),
        })
    })
}

/// An Eloquent or query builder method that returns the builder itself. `find()` returns
/// `Model|static|null`, so only a builder throughout counts.
fn builder_method_chains(db: &dyn MirDatabase, method_lower: &str) -> bool {
    let chains = |builder: &str| {
        crate::db::find_method_in_chain(db, crate::db::Fqcn::from_str(db, builder), method_lower)
            .is_some_and(|(_, method)| {
                !method.is_static
                    && method
                        .return_type
                        .as_deref()
                        .or(method.native_return.as_deref())
                        .is_some_and(|ty| {
                            !ty.types.is_empty()
                                && ty.types.iter().all(|atom| match atom {
                                    mir_types::Atomic::TStaticObject { .. }
                                    | mir_types::Atomic::TSelf { .. } => true,
                                    mir_types::Atomic::TNamedObject { fqcn, .. } => {
                                        fqcn.as_ref().eq_ignore_ascii_case(builder)
                                    }
                                    _ => false,
                                })
                        })
            })
    };
    chains(ELOQUENT_BUILDER) || chains("Illuminate\\Database\\Query\\Builder")
}

pub(crate) const FORM_REQUEST: &str = "Illuminate\\Foundation\\Http\\FormRequest";

/// A form request's validation rules, read from the literal array its `rules()` returns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FormRules {
    /// Taint of what `validated()` returns.
    pub validated: crate::flow_state::KeyTaint,
    /// Keys the rules restrict, with the kinds they make them safe for.
    pub safe: Vec<(mir_types::Name, Taint)>,
}

/// The rules of `fqcn`, a form request whose `rules()` returns one literal array.
pub fn form_request_rules(db: &dyn MirDatabase, fqcn: &str) -> Option<std::sync::Arc<FormRules>> {
    if !crate::db::extends_or_implements(db, fqcn, FORM_REQUEST) {
        return None;
    }
    let (declarer, method) =
        crate::db::find_method_in_chain(db, crate::db::Fqcn::from_str(db, fqcn), "rules")?;
    if declarer.eq_ignore_ascii_case(FORM_REQUEST) {
        return None;
    }
    let file = db.lookup_source_file(method.location.as_ref()?.file.as_ref())?;
    file_rules_methods(db, file)
        .get(&mir_types::Name::new(&declarer))
        .cloned()
}

/// The [`FormRules`] of each class in `file` whose `rules()` method returns one literal array.
#[salsa::tracked]
pub(crate) fn file_rules_methods(
    db: &dyn MirDatabase,
    file: crate::db::SourceFile,
) -> std::sync::Arc<rustc_hash::FxHashMap<mir_types::Name, std::sync::Arc<FormRules>>> {
    use php_ast::owned::{ClassMemberKind, StmtKind};
    let path = std::sync::Arc::clone(file.path(db));
    let version = crate::db::db_php_version(db);
    let text = &file.text(db);
    let parsed = db.batch_parse(&path, text, version).unwrap_or_else(|| {
        std::sync::Arc::new(crate::recursion::parse_for_file(
            &path,
            text.as_ref(),
            version,
        ))
    });
    let mut out = rustc_hash::FxHashMap::default();
    crate::body_analysis::for_each_file_scope_decl(&parsed.program.stmts, &mut |stmt| {
        let StmtKind::Class(decl) = &stmt.kind else {
            return;
        };
        let Some(name) = decl.name.as_ref().and_then(|n| n.as_str()) else {
            return;
        };
        let rules = decl
            .body
            .members
            .iter()
            .find_map(|member| match &member.kind {
                ClassMemberKind::Method(m)
                    if m.name
                        .as_str()
                        .is_some_and(|n| n.eq_ignore_ascii_case("rules")) =>
                {
                    only_returned_array(m.body.as_deref()?)
                }
                _ => None,
            });
        let Some(rules) = rules else {
            return;
        };
        let _scope = crate::db::ns_scope::enter(db, &path, stmt.span.start);
        let class = mir_types::Name::new(&crate::db::prefix_file_namespace(db, &path, name));
        out.insert(
            class,
            std::sync::Arc::new(FormRules {
                validated: crate::taint::validated_key_taints(rules),
                safe: crate::taint_guard::laravel_rule_safe_kinds(rules),
            }),
        );
    });
    std::sync::Arc::new(out)
}

/// The array literal a body returns, when its only `return` returns one.
fn only_returned_array(body: &php_ast::owned::Block) -> Option<&php_ast::owned::Expr> {
    use php_ast::owned::visitor::{walk_owned_stmt, OwnedVisitor};
    use php_ast::owned::{ExprKind, Stmt, StmtKind};
    use std::ops::ControlFlow;
    struct Returns(usize);
    impl OwnedVisitor for Returns {
        type Break = ();
        fn visit_stmt(&mut self, stmt: &Stmt) -> ControlFlow<()> {
            match &stmt.kind {
                StmtKind::Return(_) => self.0 += 1,
                StmtKind::Function(_) | StmtKind::Class(_) => return ControlFlow::Continue(()),
                _ => {}
            }
            walk_owned_stmt(self, stmt)
        }
        fn visit_expr(&mut self, _: &php_ast::owned::Expr) -> ControlFlow<()> {
            ControlFlow::Continue(())
        }
    }
    let mut returns = Returns(0);
    for stmt in body.stmts.iter() {
        let _ = returns.visit_stmt(stmt);
    }
    if returns.0 != 1 {
        return None;
    }
    body.stmts.iter().find_map(|stmt| match &stmt.kind {
        StmtKind::Return(Some(value)) if matches!(value.kind, ExprKind::Array(_)) => Some(&**value),
        _ => None,
    })
}
