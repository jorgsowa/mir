use super::Taint;
use php_ast::ast::{BuiltinType, Visibility};
use php_ast::owned::{MethodDecl, Param, TypeHint, TypeHintKind};

const ROUTE_ATTRIBUTES: &[&str] = &[
    "Symfony\\Component\\Routing\\Attribute\\Route",
    "Symfony\\Component\\Routing\\Annotation\\Route",
];

const CONTROLLER_BASES: &[&str] = &[
    "Symfony\\Bundle\\FrameworkBundle\\Controller\\AbstractController",
    "Illuminate\\Routing\\Controller",
    "Drupal\\Core\\Controller\\ControllerBase",
];

const REQUEST_CLASSES: &[&str] = &[
    "Symfony\\Component\\HttpFoundation\\Request",
    "Psr\\Http\\Message\\ServerRequestInterface",
];

/// Kinds a route parameter can carry. The router matches it against one path segment, which
/// holds no `/`, and values used as a method or callback name are restricted by the route's
/// requirements, which live outside the code.
pub const ROUTE_PARAM_TAINT: Taint = Taint::ALL
    .without(Taint::FILE)
    .without(Taint::CALLABLE)
    .without(Taint::UNSERIALIZE);

/// Parameters of a controller action the router fills from the URL: string or untyped
/// parameters of a [route action](is_route_action).
pub fn route_params<'m>(
    method: &'m MethodDecl,
    fqcn: &str,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Vec<&'m str> {
    if !is_route_action(method, fqcn, db, file) {
        return Vec::new();
    }
    route_text_params(&method.params)
}

/// A public method with a `#[Route]` attribute, of a Symfony, Laravel or Drupal base
/// controller, of a Laravel `Http\Controllers` class, or of a `*Controller` class that also
/// takes the request.
pub fn is_route_action(
    method: &MethodDecl,
    fqcn: &str,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> bool {
    let public = matches!(method.modifiers.visibility, None | Some(Visibility::Public));
    let name = method.name.as_str().unwrap_or_default();
    if !public || method.modifiers.is_static || method.body.is_none() || name.starts_with("__") {
        return false;
    }
    let resolved = |n: &php_ast::owned::Name| crate::ast_ext::resolve_ast_name(n, db, file);
    let routed = method.attributes.iter().any(|attr| {
        let name = resolved(&attr.name);
        ROUTE_ATTRIBUTES
            .iter()
            .any(|a| name.trim_start_matches('\\').eq_ignore_ascii_case(a))
    }) || CONTROLLER_BASES
        .iter()
        .any(|base| is_subclass(db, fqcn, base))
        || is_laravel_app_controller(fqcn, db)
        || (fqcn.ends_with("Controller")
            && method.params.iter().any(|p| {
                p.type_hint.as_ref().and_then(named_type).is_some_and(|n| {
                    let name = resolved(n);
                    REQUEST_CLASSES
                        .iter()
                        .any(|c| is_subclass(db, name.trim_start_matches('\\'), c))
                })
            }));
    // `callAction()` and the other methods a base controller declares aren't actions.
    let framework_method = CONTROLLER_BASES.iter().any(|base| {
        crate::db::find_method_respecting_precedence(
            db,
            crate::db::Fqcn::from_str(db, base),
            &crate::util::php_ident_lowercase(name),
        )
        .is_some()
    });
    routed && !framework_method
}

/// A Laravel controller under `Http\Controllers`: since Laravel 11 the application's base
/// controller extends no framework class.
fn is_laravel_app_controller(fqcn: &str, db: &dyn crate::db::MirDatabase) -> bool {
    fqcn.ends_with("Controller")
        && fqcn.contains("\\Http\\Controllers\\")
        && crate::frameworks::laravel::active(db)
}

/// The string or untyped parameters of a route action, which the router fills from the URL.
pub fn route_text_params(params: &[Param]) -> Vec<&str> {
    params
        .iter()
        .filter(|p| !p.variadic && takes_text(p))
        .filter_map(|p| p.name.as_str())
        .collect()
}

/// The parameters of a public function or method a library's caller fills: strings, arrays and
/// untyped ones.
pub fn public_api_params(params: &[Param]) -> Vec<&str> {
    fn input(hint: &TypeHint) -> bool {
        match &hint.kind {
            TypeHintKind::Keyword(
                BuiltinType::String
                | BuiltinType::Mixed
                | BuiltinType::Array
                | BuiltinType::Iterable,
                _,
            ) => true,
            TypeHintKind::Nullable(inner) => input(inner),
            TypeHintKind::Union(types) => types.iter().any(input),
            _ => false,
        }
    }
    params
        .iter()
        .filter(|p| p.type_hint.as_ref().is_none_or(input))
        .filter_map(|p| p.name.as_str())
        .collect()
}

/// `class` extends or implements `base`, which must be a known class: an unknown one would
/// match any class of the same short name.
fn is_subclass(db: &dyn crate::db::MirDatabase, class: &str, base: &str) -> bool {
    crate::db::find_class_like_ref(db, crate::db::Fqcn::from_str(db, base)).is_some()
        && crate::db::extends_or_implements(db, class, base)
}

fn takes_text(param: &Param) -> bool {
    fn text(hint: &TypeHint) -> bool {
        match &hint.kind {
            TypeHintKind::Keyword(BuiltinType::String | BuiltinType::Mixed, _) => true,
            TypeHintKind::Nullable(inner) => text(inner),
            _ => false,
        }
    }
    param.type_hint.as_ref().is_none_or(text)
}

pub(crate) fn named_type(hint: &TypeHint) -> Option<&php_ast::owned::Name> {
    match &hint.kind {
        TypeHintKind::Named(name) => Some(name),
        TypeHintKind::Nullable(inner) => named_type(inner),
        _ => None,
    }
}
