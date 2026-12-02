//! WordPress: escaping and sanitizing functions, filters, query-arg helpers, `wpdb`, REST
//! requests and hook handlers. Function rules apply only while WordPress is active; see
//! [`super`].

mod access_control;
mod access_facts;
mod rest_args;

pub(crate) use rest_args::{closure_handler, function_handler, method_handler, seed_handler_args};

use php_ast::owned::{Arg, Expr, ExprKind};

use super::Framework;
use crate::db::MirDatabase;
use crate::flow_state::FlowState;
use crate::taint::Taint;

pub(crate) fn active(db: &dyn MirDatabase) -> bool {
    super::active(db, Framework::WordPress)
}

/// Report AJAX, admin-post and REST handlers that change state without checking who asks.
pub(crate) fn check_hook_registration(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    fn_name_lower: &str,
    args: &[Arg],
    ctx: &FlowState,
    span: php_ast::Span,
) {
    if matches!(fn_name_lower, "add_action" | "register_rest_route") && active(ea.db) {
        access_control::check_hook_registration(ea, fn_name_lower, args, ctx, span);
    }
}

/// Taint kinds a WordPress escaping or sanitizing function removes from its first argument.
pub(crate) fn sanitized_kinds(db: &dyn MirDatabase, fn_name_lower: &str) -> Option<Taint> {
    sanitizer_kinds(fn_name_lower).filter(|_| active(db))
}

fn sanitizer_kinds(fn_name_lower: &str) -> Option<Taint> {
    // Output limited to `[A-Za-z0-9_-]`, which can still name a function.
    let identifier = Taint::ALL.without(Taint::CALLABLE);
    let kinds = match fn_name_lower {
        "esc_html"
        | "esc_attr"
        | "esc_textarea"
        | "esc_xml"
        | "esc_js"
        | "wp_kses"
        | "wp_kses_post"
        | "wp_kses_data"
        | "wp_filter_kses"
        | "wp_filter_post_kses"
        | "wp_filter_nohtml_kses"
        | "wp_strip_all_tags"
        | "sanitize_textarea_field" => Taint::HTML,
        // Drops characters outside the URL set, line breaks included, and unsafe protocols.
        "esc_url" => Taint::HTML | Taint::HEADER | Taint::COOKIE,
        "esc_url_raw" | "sanitize_url" => Taint::HEADER | Taint::COOKIE,
        "sanitize_text_field" | "sanitize_user" => Taint::HTML | Taint::HEADER | Taint::COOKIE,
        "sanitize_email" => Taint::HEADER | Taint::COOKIE,
        "esc_sql" => Taint::SQL_QUOTED,
        // Keeps URL characters only, and only http(s) URLs to hosts the site allows.
        "wp_validate_redirect" => Taint::HTML | Taint::HEADER | Taint::COOKIE | Taint::SSRF,
        // Core hooks `sanitize_title_with_dashes` onto the `sanitize_title` filter.
        "sanitize_key"
        | "sanitize_html_class"
        | "sanitize_title"
        | "sanitize_title_for_query"
        | "sanitize_title_with_dashes"
        | "tag_escape"
        | "sanitize_file_name" => identifier,
        _ => return None,
    };
    Some(kinds)
}

/// `sanitize_file_name()` keeps the client's extension; `wp_check_filetype()` checks it.
pub(crate) fn keeps_file_name(db: &dyn MirDatabase, fn_name_lower: &str) -> bool {
    fn_name_lower == "sanitize_file_name" && active(db)
}

pub(crate) fn checks_file_type(db: &dyn MirDatabase, fn_name_lower: &str) -> bool {
    matches!(
        fn_name_lower,
        "wp_check_filetype" | "wp_check_filetype_and_ext"
    ) && active(db)
}

/// Upload handlers moving a PHP temporary file into the uploads directory under a sanitized
/// name with an allowed extension; the client picks neither the path nor `tmp_name`.
pub(crate) fn handles_upload(db: &dyn MirDatabase, fn_name_lower: &str) -> bool {
    matches!(
        fn_name_lower,
        "wp_handle_upload" | "wp_handle_sideload" | "_wp_handle_upload"
    ) && active(db)
}

/// The WordPress HTTP API's request functions, which return the remote server's response.
pub(crate) fn fetches_url(db: &dyn MirDatabase, fn_name_lower: &str) -> bool {
    matches!(
        fn_name_lower,
        "wp_remote_get"
            | "wp_remote_post"
            | "wp_remote_head"
            | "wp_remote_request"
            | "wp_safe_remote_get"
            | "wp_safe_remote_post"
            | "wp_safe_remote_head"
            | "wp_safe_remote_request"
    ) && active(db)
}

/// The block name in `$registry->get_registered('core/x')`.
pub(crate) fn registered_block_name(
    db: &dyn MirDatabase,
    value: &Expr,
) -> Option<std::sync::Arc<str>> {
    let ExprKind::MethodCall(mc) = &crate::taint::unwrap_parens(value).kind else {
        return None;
    };
    let ExprKind::Identifier(method) = &mc.method.kind else {
        return None;
    };
    if !method.eq_ignore_ascii_case("get_registered") || !active(db) {
        return None;
    }
    match &crate::taint_guard::positional_arg(&mc.args, 0)?.kind {
        ExprKind::String(name) => Some(crate::ast_ext::ByteStringExt::as_str(name).into()),
        _ => None,
    }
}

/// The function rendering core block `name`: `core/legacy-widget` renders with
/// `render_block_core_legacy_widget()`.
pub(crate) fn core_block_render_callback(name: &str) -> Option<String> {
    let block = name.strip_prefix("core/")?;
    (!block.is_empty()
        && block
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'))
    .then(|| format!("render_block_core_{}", block.replace('-', "_")))
}

/// `wp_json_encode()` hands its value and flags to `json_encode()`.
pub(crate) fn encodes_json(db: &dyn MirDatabase, fn_name_lower: &str) -> bool {
    fn_name_lower == "wp_json_encode" && active(db)
}

/// `wp_unslash()` returns its argument without the slashes WordPress adds to request data.
pub(crate) fn passes_value_through(db: &dyn MirDatabase, fn_name_lower: &str) -> bool {
    fn_name_lower == "wp_unslash" && active(db)
}

/// The argument whose filtered value an `apply_filters()` call returns; the hook's other
/// arguments are context for its callbacks.
pub(crate) fn filtered_value<'a>(
    db: &dyn MirDatabase,
    fn_name_lower: &str,
    args: &'a [Arg],
) -> Option<Option<&'a Expr>> {
    if !matches!(
        fn_name_lower,
        "apply_filters" | "apply_filters_ref_array" | "apply_filters_deprecated"
    ) || !active(db)
    {
        return None;
    }
    let mut value = crate::taint_guard::positional_arg(args, 1);
    // `apply_filters_ref_array()` filters the first element of its arguments.
    if fn_name_lower == "apply_filters_ref_array" {
        if let Some(ExprKind::Array(items)) = value.map(|v| &crate::taint::unwrap_parens(v).kind) {
            if let Some(first) = items.first().filter(|i| !i.is_spread()) {
                value = Some(first.value());
            }
        }
    }
    Some(value)
}

/// Whether `apply_filters()` returns the value of its second argument, for key tracking.
pub(crate) fn returns_filtered_value(db: &dyn MirDatabase, fn_name_lower: &str) -> bool {
    matches!(fn_name_lower, "apply_filters" | "apply_filters_deprecated") && active(db)
}

/// An `add_query_arg()` or `remove_query_arg()` given the URL to change, so it doesn't fall back
/// to the request URI.
pub(crate) fn passes_query_arg_url(
    db: &dyn MirDatabase,
    fn_name_lower: &str,
    args: &[Arg],
    ctx: &FlowState,
) -> bool {
    let array_form = || match crate::taint_guard::positional_arg(args, 0).map(|a| &a.kind) {
        Some(ExprKind::Array(_)) => true,
        Some(ExprKind::Variable(name)) => {
            let ty = ctx.get_var(name);
            !ty.types.is_empty() && ty.types.iter().all(|a| a.is_array())
        }
        _ => false,
    };
    let url_index = match fn_name_lower {
        "add_query_arg" if array_form() => 1,
        "add_query_arg" => 2,
        "remove_query_arg" => 1,
        _ => return false,
    };
    active(db)
        && args.len() == url_index + 1
        && crate::taint_guard::positional_arg(args, url_index)
            .is_some_and(|url| !matches!(url.kind, ExprKind::Bool(false)))
}

/// `WP_REST_Request`, whose parameters, body and headers come from the client.
pub(crate) const REST_REQUEST: &str = "WP_REST_Request";

pub(crate) const REST_REQUEST_ACCESSORS: &[&str] = &[
    "get_param",
    "get_params",
    "get_query_params",
    "get_body_params",
    "get_json_params",
    "get_url_params",
    "get_file_params",
    "get_body",
    "get_header",
    "get_headers",
];

pub(crate) fn is_rest_request(db: &dyn MirDatabase, fqcn: &str) -> bool {
    fqcn.eq_ignore_ascii_case(REST_REQUEST)
        || crate::db::extends_or_implements(db, fqcn, REST_REQUEST)
}

/// WordPress's query classes, which escape, cast or allowlist each query var before it reaches
/// SQL. Their bodies splice the vars through `$this` properties and nested clause arrays, where
/// summaries mix every key's taint, so they're described here instead.
const QUERY_CLASSES: &[&str] = &[
    "WP_Query",
    "WP_Comment_Query",
    "WP_User_Query",
    "WP_Term_Query",
    "WP_Site_Query",
    "WP_Network_Query",
    "WP_Tax_Query",
    "WP_Meta_Query",
    "WP_Date_Query",
];

/// Whether `owner_fqcn`'s methods escape the query vars they're given, so their arguments
/// reach no SQL statement.
pub(crate) fn escapes_query_vars(owner_fqcn: &str) -> bool {
    QUERY_CLASSES
        .iter()
        .any(|class| owner_fqcn.eq_ignore_ascii_case(class))
}

fn is_wpdb(db: &dyn MirDatabase, fqcn: &str) -> bool {
    fqcn.eq_ignore_ascii_case("wpdb") || crate::db::extends_or_implements(db, fqcn, "wpdb")
}

/// `wpdb` methods whose statement comes first: the query methods and the write helpers' table.
const WPDB_STATEMENT_METHODS: &[&str] = &[
    "query",
    "prepare",
    "get_var",
    "get_row",
    "get_col",
    "get_results",
    "insert",
    "replace",
    "update",
    "delete",
    "_insert_replace_helper",
];

/// `wpdb`'s query and escaping API, described here rather than by summaries of its bodies: the
/// write helpers bind each value through a placeholder, and the column metadata its internals
/// splice into statements can't be told apart from the values in a summary.
pub(crate) fn is_modelled_sql_method(db: &dyn MirDatabase, fqcn: &str, method_lower: &str) -> bool {
    (WPDB_STATEMENT_METHODS.contains(&method_lower)
        || matches!(
            method_lower,
            "strip_invalid_text_for_column" | "_escape" | "escape" | "_real_escape"
        ))
        && is_wpdb(db, fqcn)
}

/// A `wpdb` method taking an SQL statement: `prepare()` escapes its placeholder values, not the
/// statement around them, and the write helpers take the table first.
pub(crate) fn is_sql_statement_method(
    db: &dyn MirDatabase,
    fqcn: &str,
    method_lower: &str,
) -> bool {
    WPDB_STATEMENT_METHODS.contains(&method_lower) && is_wpdb(db, fqcn)
}

/// Taint kinds a `wpdb` method's result doesn't carry from its arguments.
pub(crate) fn wpdb_method_kinds(
    db: &dyn MirDatabase,
    fqcn: &str,
    method_lower: &str,
) -> Option<Taint> {
    let kinds = match method_lower {
        // The statement's own taint is reported at the call; values become quoted literals.
        "prepare" => Taint::SQL,
        "_escape" | "escape" | "_real_escape" => Taint::SQL_QUOTED,
        // Rows come from the database, not from the statement.
        "query"
        | "get_var"
        | "get_row"
        | "get_col"
        | "get_results"
        | "insert"
        | "replace"
        | "update"
        | "delete"
        | "_insert_replace_helper" => Taint::ALL,
        // Removing invalid characters keeps the value's taint.
        "strip_invalid_text_for_column" => Taint::NONE,
        _ => return None,
    };
    is_wpdb(db, fqcn).then_some(kinds)
}
