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
