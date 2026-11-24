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
