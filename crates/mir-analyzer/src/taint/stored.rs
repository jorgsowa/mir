//! Opt-in sources for data the application stored earlier: database rows, the session, and
//! Eloquent model attributes. Request data saved by one request reaches sinks in another.

use php_ast::owned::{Arg, ExprKind};

/// Database fetches, and the session read through Laravel's `session('key')`.
pub fn reads_stored_data(
    db: &dyn crate::db::MirDatabase,
    fn_name_lower: &str,
    args: &[Arg],
) -> bool {
    if !db.stored_taint() {
        return false;
    }
    match fn_name_lower {
        "mysqli_query"
        | "mysqli_fetch_assoc"
        | "mysqli_fetch_array"
        | "mysqli_fetch_row"
        | "mysqli_fetch_object"
        | "mysqli_fetch_all"
        | "mysqli_fetch_column"
        | "mysql_query"
        | "mysql_fetch_assoc"
        | "mysql_fetch_array"
        | "mysql_fetch_row"
        | "mysql_fetch_object"
        | "mysql_result"
        | "pg_query"
        | "pg_query_params"
        | "pg_execute"
        | "pg_fetch_assoc"
        | "pg_fetch_array"
        | "pg_fetch_row"
        | "pg_fetch_object"
        | "pg_fetch_all"
        | "pg_fetch_all_columns"
        | "pg_fetch_result"
        | "odbc_fetch_array"
        | "odbc_fetch_object"
        | "odbc_result"
        | "oci_fetch"
        | "oci_fetch_array"
        | "oci_fetch_assoc"
        | "oci_fetch_object"
        | "oci_fetch_row"
        | "oci_result" => true,
        "session" => {
            crate::frameworks::laravel::active(db)
                && args
                    .first()
                    .and_then(|a| a.value())
                    .is_some_and(|v| !matches!(v.kind, ExprKind::Array(_)))
        }
        "get_post_meta" | "get_user_meta" | "get_comment_meta" | "get_term_meta"
        | "get_metadata" => crate::frameworks::wordpress::active(db),
        _ => false,
    }
}

/// Classes returning stored data, with the methods that return it.
const STORED_DATA_METHODS: &[(&str, &[&str])] = &[
    ("mysqli", &["query"]),
    (
        "mysqli_result",
        &[
            "fetch_assoc",
            "fetch_array",
            "fetch_row",
            "fetch_object",
            "fetch_all",
            "fetch_column",
        ],
    ),
    ("mysqli_stmt", &["get_result"]),
    ("PDO", &["query"]),
    (
        "PDOStatement",
        &["fetch", "fetchall", "fetchcolumn", "fetchobject"],
    ),
    ("SQLite3", &["query", "querysingle"]),
    ("SQLite3Result", &["fetcharray"]),
    ("wpdb", &["get_results", "get_row", "get_var", "get_col"]),
    (
        "Doctrine\\ORM\\AbstractQuery",
        &[
            "getresult",
            "getarrayresult",
            "getscalarresult",
            "getsingleresult",
            "getoneornullresult",
            "getsinglescalarresult",
            "getsinglecolumnresult",
            "toiterable",
            "execute",
        ],
    ),
    (
        "Doctrine\\Persistence\\ObjectRepository",
        &["find", "findall", "findby", "findoneby"],
    ),
    ("Doctrine\\ORM\\EntityManagerInterface", &["find"]),
    ("Illuminate\\Database\\Query\\Builder", ELOQUENT_RETRIEVALS),
    (
        "Illuminate\\Database\\Eloquent\\Builder",
        ELOQUENT_RETRIEVALS,
    ),
    (
        "Illuminate\\Database\\Eloquent\\Relations\\Relation",
        ELOQUENT_RETRIEVALS,
    ),
    (
        "Illuminate\\Database\\ConnectionInterface",
        &["select", "selectone", "scalar", "cursor"],
    ),
    (
        "Illuminate\\Contracts\\Session\\Session",
        &["get", "pull", "all", "only"],
    ),
    (
        "Symfony\\Component\\HttpFoundation\\Session\\SessionInterface",
        &["get", "all"],
    ),
    (
        "Symfony\\Component\\HttpFoundation\\Session\\Flash\\FlashBagInterface",
        &["get", "peek", "all", "peekall"],
    ),
];

/// Classes whose methods prefixed `fetch` or `iterate` return rows: Doctrine DBAL.
const ROW_FETCHERS: &[&str] = &["Doctrine\\DBAL\\Result", "Doctrine\\DBAL\\Connection"];

/// Methods of a Laravel query builder, or a model called statically, that load rows.
const ELOQUENT_RETRIEVALS: &[&str] = &[
    "get",
    "first",
    "firstorfail",
    "firstwhere",
    "find",
    "findorfail",
    "findmany",
    "sole",
    "value",
    "pluck",
    "cursor",
    "lazy",
    "paginate",
    "simplepaginate",
    "cursorpaginate",
    "all",
];

pub(crate) fn is_eloquent_retrieval(method_lower: &str) -> bool {
    ELOQUENT_RETRIEVALS.contains(&method_lower)
}

/// A method returning stored data: a database row or result, or a session value.
pub fn is_stored_data_method(
    db: &dyn crate::db::MirDatabase,
    fqcn: &str,
    method_lower: &str,
) -> bool {
    if !db.stored_taint() {
        return false;
    }
    let is_a = |class: &str| {
        fqcn.eq_ignore_ascii_case(class) || crate::db::extends_or_implements(db, fqcn, class)
    };
    STORED_DATA_METHODS
        .iter()
        .any(|(class, methods)| methods.contains(&method_lower) && is_a(class))
        || ((method_lower.starts_with("fetch") || method_lower.starts_with("iterate"))
            && ROW_FETCHERS.iter().any(|class| is_a(class)))
}

/// A static call returning stored data: `DB::select()`, `Session::get()`, or a model's
/// `User::find()` and other retrievals.
pub fn is_stored_data_static_call(
    db: &dyn crate::db::MirDatabase,
    fqcn: &str,
    method_lower: &str,
) -> bool {
    if !db.stored_taint() {
        return false;
    }
    match fqcn.trim_start_matches('\\') {
        "Illuminate\\Support\\Facades\\DB" | "DB" => {
            matches!(method_lower, "select" | "selectone" | "scalar" | "cursor")
        }
        "Illuminate\\Support\\Facades\\Session" | "Session" => {
            matches!(method_lower, "get" | "pull" | "all" | "only")
        }
        class => is_eloquent_retrieval(method_lower) && is_eloquent_model(db, class),
    }
}

/// `$_SESSION`, while stored data is a source.
pub fn is_stored_superglobal(db: &dyn crate::db::MirDatabase, name: &str) -> bool {
    name == "_SESSION" && db.stored_taint()
}

/// An attribute of an Eloquent model, which `__get()` reads from the model's row.
pub fn is_model_attribute(db: &dyn crate::db::MirDatabase, fqcn: &str, prop: &str) -> bool {
    db.stored_taint()
        && is_eloquent_model(db, fqcn)
        && crate::db::find_property_in_chain(db, crate::db::Fqcn::from_str(db, fqcn), prop)
            .is_none()
}

fn is_eloquent_model(db: &dyn crate::db::MirDatabase, fqcn: &str) -> bool {
    crate::db::extends_or_implements(db, fqcn, "Illuminate\\Database\\Eloquent\\Model")
}
