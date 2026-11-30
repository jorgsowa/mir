use super::*;
use crate::ast_ext::ArgExt as _;
use crate::ast_ext::ByteStringExt as _;
use crate::ast_ext::NameBareExt as _;
use crate::ast_ext::NameResolveExt as _;

// ---------------------------------------------------------------------------
// Superglobal names (without the $ prefix, as stored in FlowState::vars)
// ---------------------------------------------------------------------------

/// Superglobals holding request data; `$_ENV` comes from the process environment.
pub const SUPERGLOBALS: &[&str] = &["_GET", "_POST", "_REQUEST", "_COOKIE", "_FILES", "_SERVER"];

pub fn is_superglobal(name: &str) -> bool {
    SUPERGLOBALS.contains(&name)
}

/// `$_SERVER` keys a client controls; the rest come from the server or environment.
pub(super) fn is_request_server_key(key: &str) -> bool {
    key.starts_with("HTTP_")
        || key.starts_with("REDIRECT_HTTP_")
        || matches!(
            key,
            "REMOTE_HOST"
                | "REQUEST_URI"
                | "QUERY_STRING"
                | "PHP_SELF"
                | "PATH_INFO"
                | "PATH_TRANSLATED"
                | "ORIG_PATH_INFO"
                | "REQUEST_METHOD"
                | "CONTENT_TYPE"
                | "CONTENT_LENGTH"
                | "PHP_AUTH_USER"
                | "PHP_AUTH_PW"
                | "PHP_AUTH_DIGEST"
                | "REMOTE_USER"
                | "REDIRECT_URL"
                | "REDIRECT_QUERY_STRING"
                | "UNENCODED_URL"
                | "SERVER_NAME"
        )
}

/// The key of a `$_SERVER[$key]` read whose entry isn't known statically.
pub fn server_dynamic_key(aa: &php_ast::owned::ArrayAccessExpr) -> Option<&Expr> {
    let key = aa.index.as_ref()?;
    (is_superglobal_var(&aa.array, "_SERVER")
        && !matches!(key.kind, ExprKind::String(_) | ExprKind::Int(_)))
    .then_some(key)
}

/// Whether a key expression starts with the `HTTP_` header prefix.
pub fn starts_with_header_prefix(key: &Expr) -> bool {
    match &key.kind {
        ExprKind::String(s) => s.as_str().starts_with("HTTP_"),
        ExprKind::Parenthesized(inner) => starts_with_header_prefix(inner),
        ExprKind::Binary(b) if matches!(b.op, php_ast::ast::BinaryOp::Concat) => {
            starts_with_header_prefix(&b.left)
        }
        ExprKind::InterpolatedString(parts) => matches!(
            parts.first(),
            Some(StringPart::Literal(l)) if l.as_str().starts_with("HTTP_")
        ),
        _ => false,
    }
}

/// Taint of `$_SERVER[$key]`: request entries when the key can name one,
/// otherwise whatever the key itself carries.
pub(super) fn server_dynamic_read_taint(
    key: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    if starts_with_header_prefix(key) {
        return Taint::ALL;
    }
    if let ExprKind::Variable(name) = &unwrap_parens(key).kind {
        let ty = ctx.get_var(name);
        let literals: Option<Vec<&str>> = ty
            .types
            .iter()
            .map(|a| match a {
                mir_types::Atomic::TLiteralString(s) => Some(s.as_ref()),
                _ => None,
            })
            .collect();
        if let Some(literals) = literals.filter(|l| !l.is_empty()) {
            return if literals.iter().any(|l| is_request_server_key(l)) {
                Taint::ALL
            } else {
                Taint::NONE
            };
        }
    }
    expr_taint(key, ctx, db, file)
}

/// Key argument of a Symfony `$request->server->get($key)` read, when the receiver is the `server` bag.
pub fn server_bag_read_key<'a>(
    object: &Expr,
    method: &Expr,
    args: &'a [php_ast::owned::Arg],
) -> Option<&'a Expr> {
    let first = args.first().filter(|a| !a.unpack() && a.name.is_none())?;
    let (ExprKind::PropertyAccess(pa) | ExprKind::NullsafePropertyAccess(pa)) =
        &unwrap_parens(object).kind
    else {
        return None;
    };
    let prop = match &pa.property.kind {
        ExprKind::Identifier(prop) => &**prop,
        ExprKind::String(prop) => prop.as_str(),
        _ => return None,
    };
    let ExprKind::Identifier(method) = &method.kind else {
        return None;
    };
    (prop == "server"
        && ["get", "getstring", "filter"]
            .iter()
            .any(|name| method.eq_ignore_ascii_case(name)))
    .then_some(first.value()?)
}

/// Whether a key expression names a client-controlled `$_SERVER` entry.
pub fn is_request_server_key_expr(key: &Expr) -> bool {
    starts_with_header_prefix(key)
        || matches!(&unwrap_parens(key).kind, ExprKind::String(k) if is_request_server_key(k.as_str()))
}

/// Taint of a `$request->server->get($key, $default)` read.
pub(super) fn server_bag_read_taint(
    key: &Expr,
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    let entry = match &unwrap_parens(key).kind {
        ExprKind::String(k) if is_request_server_key(k.as_str()) => Taint::ALL,
        ExprKind::String(_) => Taint::NONE,
        _ => server_dynamic_read_taint(key, ctx, db, file),
    };
    entry | args_taint(&args[1..], ctx, db, file)
}

pub(super) fn is_superglobal_var(expr: &Expr, name: &str) -> bool {
    matches!(&expr.kind, ExprKind::Variable(v) if &**v == name)
}

/// A superglobal entry PHP, the server or the environment sets rather than the
/// client: `$_SERVER['DOCUMENT_ROOT']`, `$_FILES[x]['tmp_name']`.
pub fn is_trusted_superglobal_field(aa: &php_ast::owned::ArrayAccessExpr) -> bool {
    let Some(ExprKind::String(key)) = aa.index.as_ref().map(|i| &i.kind) else {
        return false;
    };
    if is_superglobal_var(&aa.array, "_SERVER") {
        return !is_request_server_key(key.as_str());
    }
    let ExprKind::ArrayAccess(file_entry) = &aa.array.kind else {
        return false;
    };
    matches!(key.as_str(), "tmp_name" | "size" | "error")
        && is_superglobal_var(&file_entry.array, "_FILES")
}

/// The global variable `$GLOBALS['name']` reads.
pub fn globals_entry(aa: &php_ast::owned::ArrayAccessExpr) -> Option<&str> {
    let Some(ExprKind::String(key)) = aa.index.as_ref().map(|i| &i.kind) else {
        return None;
    };
    is_superglobal_var(&aa.array, "GLOBALS").then_some(key.as_str())
}

/// `$GLOBALS['_GET']` reads the superglobal itself.
pub fn is_globals_superglobal_alias(aa: &php_ast::owned::ArrayAccessExpr) -> bool {
    matches!(aa.index.as_ref().map(|i| &i.kind), Some(ExprKind::String(key)) if is_superglobal(key.as_str()))
        && is_superglobal_var(&aa.array, "GLOBALS")
}

pub const SYMFONY_REQUEST: &str = "Symfony\\Component\\HttpFoundation\\Request";

/// `Request` properties holding client data (`$request->query->get('q')`).
/// `attributes` is read per key: the router keeps its own entries under `_` keys.
pub(super) const REQUEST_BAG_PROPERTIES: &[&str] =
    &["query", "request", "cookies", "headers", "files", "server"];

/// Request accessors returning client data: Symfony's `Request`, Laravel's
/// subclass, and PSR-7 server requests.
pub fn is_framework_request_source(
    db: &dyn crate::db::MirDatabase,
    fqcn: &str,
    method_lower: &str,
) -> bool {
    let is_a = |base: &str| {
        fqcn.eq_ignore_ascii_case(base) || crate::db::extends_or_implements(db, fqcn, base)
    };
    let symfony_accessor = matches!(
        method_lower,
        "get"
            | "getcontent"
            | "getpayload"
            | "toarray"
            | "geturi"
            | "getrequesturi"
            | "getpathinfo"
            | "getquerystring"
            | "gethost"
            | "gethttphost"
            | "getschemeandhttphost"
            | "getbaseurl"
            | "getbasepath"
            | "getuserinfo"
            | "getuser"
            | "getpassword"
            | "getpreferredlanguage"
            | "getlanguages"
            | "getcharsets"
            | "getencodings"
            | "getacceptablecontenttypes"
            | "getetags"
            | "getrequestformat"
    ) || is_laravel_request_accessor(method_lower);
    let server_request_accessor = matches!(
        method_lower,
        "getqueryparams"
            | "getparsedbody"
            | "getcookieparams"
            | "getuploadedfiles"
            | "getserverparams"
            | "getheader"
            | "getheaderline"
            | "getheaders"
            | "getbody"
            | "geturi"
            | "getrequesttarget"
    );
    let other_framework = OTHER_FRAMEWORK_REQUESTS
        .iter()
        .any(|(class, methods)| methods.contains(&method_lower) && is_a(class))
        || (crate::frameworks::wordpress::REST_REQUEST_ACCESSORS.contains(&method_lower)
            && crate::frameworks::wordpress::is_rest_request(db, fqcn));
    if other_framework {
        return true;
    }
    // Most method names are no accessor of any request type: skip the hierarchy walks.
    if !(symfony_accessor || server_request_accessor) {
        return false;
    }
    if is_a(SYMFONY_REQUEST) {
        return symfony_accessor;
    }
    // A plain `RequestInterface` is an outgoing client request: its data is the caller's own.
    server_request_accessor && is_a("Psr\\Http\\Message\\ServerRequestInterface")
}

/// Request classes of other frameworks, with their accessors returning client data.
/// Joomla's `Input::get()` is left out: it keeps only `[A-Za-z0-9._-]` by default.
const OTHER_FRAMEWORK_REQUESTS: &[(&str, &[&str])] = &[
    (
        "yii\\web\\Request",
        &[
            "get",
            "post",
            "getqueryparam",
            "getqueryparams",
            "getbodyparam",
            "getbodyparams",
            "getrawbody",
            "getquerystring",
            "geturl",
            "getabsoluteurl",
            "getpathinfo",
            "getuseragent",
            "getreferrer",
            "getauthuser",
            "getauthpassword",
            "getheaders",
        ],
    ),
    (
        "CodeIgniter\\HTTP\\IncomingRequest",
        &[
            "getget",
            "getpost",
            "getvar",
            "getgetpost",
            "getpostget",
            "getcookie",
            "getjson",
            "getjsonvar",
            "getrawinput",
            "getrawinputvar",
            "getbody",
            "getheaderline",
            "getuseragent",
            "getpath",
        ],
    ),
    (
        "CI_Input",
        &[
            "get",
            "post",
            "get_post",
            "post_get",
            "cookie",
            "input_stream",
            "request_headers",
            "get_request_header",
            "user_agent",
        ],
    ),
    (
        "Cake\\Http\\ServerRequest",
        &[
            "getdata",
            "getquery",
            "getparam",
            "getcookie",
            "input",
            "referer",
            "getpath",
        ],
    ),
    (
        "Laminas\\Http\\Request",
        &[
            "getquery",
            "getpost",
            "getcookie",
            "getfiles",
            "getcontent",
            "geturistring",
            "getrequesturi",
        ],
    ),
    ("Illuminate\\Session\\Store", &["getoldinput"]),
    (
        "Joomla\\Input\\Input",
        &[
            "getstring",
            "getraw",
            "gethtml",
            "getarray",
            "getpath",
            "getusername",
            "getbase64",
        ],
    ),
    (
        "JInput",
        &[
            "getstring",
            "getraw",
            "gethtml",
            "getarray",
            "getpath",
            "getusername",
            "getbase64",
        ],
    ),
];

/// Kinds a request accessor's result can't carry.
pub(super) fn request_source_safe_kinds(method_lower: &str) -> Taint {
    match method_lower {
        // Symfony rejects hosts with characters outside `[-a-zA-Z0-9_.:\[\]]`: no `/` or shell
        // metacharacter. A URL aimed at the request's own host is HostHeaderInjection, not SSRF.
        "gethost" | "gethttphost" => Taint::FILE | Taint::SHELL | Taint::SSRF,
        // Starts with `http://` or `https://`, so it can't name a function or method either.
        "getschemeandhttphost" => Taint::SHELL | Taint::SSRF | Taint::CALLABLE,
        // Starts with the scheme and host above; the client picks only the path and query.
        "geturi" => Taint::SSRF | Taint::CALLABLE,
        // The base path is where the site sits under that host, as every absolute URL it builds starts.
        "getbasepath" | "getbaseurl" => Taint::SSRF,
        _ => Taint::NONE,
    }
}

/// A branch merge can leave `Sub|Base` in a union; `Sub` adds nothing over `Base`.
pub(super) fn absorbed_by_supertype(
    db: &dyn crate::db::MirDatabase,
    fqcn: &str,
    ty: &mir_types::Type,
) -> bool {
    ty.types.iter().any(|atom| {
        matches!(atom, mir_types::Atomic::TNamedObject { fqcn: other, .. }
            if !other.eq_ignore_ascii_case(fqcn) && crate::db::extends_or_implements(db, fqcn, other))
    })
}

pub(super) fn is_laravel_request_accessor(method_lower: &str) -> bool {
    matches!(
        method_lower,
        "input"
            | "query"
            | "post"
            | "cookie"
            | "header"
            | "server"
            | "all"
            | "only"
            | "except"
            | "json"
            | "string"
            | "str"
            | "keys"
            | "collect"
            | "route"
            | "fullurl"
            | "fullurlwithquery"
            | "fullurlwithoutquery"
            | "url"
            | "path"
            | "decodedpath"
            | "segment"
            | "segments"
            | "useragent"
            | "bearertoken"
            | "validated"
            | "safe"
            | "old"
            | "file"
            | "allfiles"
    )
}

/// `Request::input('q')` through Laravel's facades.
pub fn is_laravel_request_facade_source(class: &str, method_lower: &str) -> bool {
    matches!(
        class.trim_start_matches('\\'),
        "Request"
            | "Input"
            | "Illuminate\\Support\\Facades\\Request"
            | "Illuminate\\Support\\Facades\\Input"
    ) && (method_lower == "get" || is_laravel_request_accessor(method_lower))
}

/// Magic properties of Yii's `Request` holding client data (`$request->headers->get('X')`).
/// `cookies` is left out: Yii validates their MAC by default.
const YII_REQUEST_PROPERTIES: &[&str] = &[
    "headers",
    "queryParams",
    "bodyParams",
    "rawBody",
    "queryString",
    "url",
    "absoluteUrl",
    "pathInfo",
    "userAgent",
    "referrer",
    "authUser",
    "authPassword",
];

/// `$request->query` and the other client-data bags of a Symfony or Yii request.
pub fn is_request_bag_property(db: &dyn crate::db::MirDatabase, fqcn: &str, prop: &str) -> bool {
    let is_a = |base: &str| {
        fqcn.eq_ignore_ascii_case(base) || crate::db::extends_or_implements(db, fqcn, base)
    };
    (REQUEST_BAG_PROPERTIES.contains(&prop) && is_a(SYMFONY_REQUEST))
        || (YII_REQUEST_PROPERTIES.contains(&prop) && is_a("yii\\web\\Request"))
}

/// Key argument of a `$request->attributes->get($key)` read.
pub fn attributes_bag_read_key<'a>(
    object: &Expr,
    method: &Expr,
    args: &'a [php_ast::owned::Arg],
) -> Option<&'a Expr> {
    let first = args.first().filter(|a| !a.unpack() && a.name.is_none())?;
    let (ExprKind::PropertyAccess(pa) | ExprKind::NullsafePropertyAccess(pa)) =
        &unwrap_parens(object).kind
    else {
        return None;
    };
    let ExprKind::Identifier(prop) = &pa.property.kind else {
        return None;
    };
    let ExprKind::Identifier(method) = &method.kind else {
        return None;
    };
    (&**prop == "attributes"
        && (method.eq_ignore_ascii_case("get") || method.eq_ignore_ascii_case("getstring")))
    .then_some(first.value()?)
}

/// A route parameter key: the router stores its own entries under `_`-prefixed keys
/// (`_controller`, `_route`), and the rest come from the URL. A dynamic key may name either.
pub fn is_route_parameter_key(key: &Expr) -> bool {
    matches!(&unwrap_parens(key).kind, ExprKind::String(k) if !k.as_str().is_empty() && !k.as_str().starts_with('_'))
}

/// `$request->getAttribute('id')` on a PSR-7 server request reads a route parameter.
pub fn is_psr7_route_attribute_read(
    db: &dyn crate::db::MirDatabase,
    fqcn: &str,
    method_lower: &str,
    args: &[php_ast::owned::Arg],
) -> bool {
    const SERVER_REQUEST: &str = "Psr\\Http\\Message\\ServerRequestInterface";
    method_lower == "getattribute"
        && args
            .first()
            .and_then(|a| a.value())
            .is_some_and(is_route_parameter_key)
        && (fqcn.eq_ignore_ascii_case(SERVER_REQUEST)
            || crate::db::extends_or_implements(db, fqcn, SERVER_REQUEST))
}

/// Joomla application and list model classes whose `getUserStateFromRequest()` reads request
/// input (remembered in the session) and whose list model state is filled from it.
const JOOMLA_APPLICATIONS: &[&str] = &[
    "Joomla\\CMS\\Application\\CMSApplication",
    "Joomla\\CMS\\Application\\CMSApplicationInterface",
    "JApplicationCms",
    "JApplication",
];
const JOOMLA_LIST_MODELS: &[&str] = &["Joomla\\CMS\\MVC\\Model\\ListModel", "JModelList"];

/// List model state keys `ListModel::populateState()` checks against an allowlist or casts.
const JOOMLA_VALIDATED_LIST_STATE: &[&str] = &[
    "list.ordering",
    "list.direction",
    "list.limit",
    "list.start",
    "list.select",
];

/// Whether a method may return request data kept in framework state: Joomla's
/// `getUserStateFromRequest()` and a list model's `getState()`.
pub fn is_framework_state_source(
    db: &dyn crate::db::MirDatabase,
    fqcn: &str,
    method_lower: &str,
) -> bool {
    let is_a = |bases: &[&str]| {
        bases.iter().any(|base| {
            fqcn.eq_ignore_ascii_case(base) || crate::db::extends_or_implements(db, fqcn, base)
        })
    };
    match method_lower {
        "getuserstatefromrequest" => is_a(JOOMLA_APPLICATIONS) || is_a(JOOMLA_LIST_MODELS),
        "getstate" => is_a(JOOMLA_LIST_MODELS),
        _ => false,
    }
}

/// Taint of a read of request data kept in framework state, when the call is one.
/// `getState()` is a source for the `filter.*` and `list.*` keys only, and
/// `getUserStateFromRequest()` unless its type argument filters the value to a number,
/// a boolean or `[A-Za-z0-9._-]`.
pub fn framework_state_read_taint(
    db: &dyn crate::db::MirDatabase,
    fqcn: &str,
    method_lower: &str,
    args: &[php_ast::owned::Arg],
) -> Option<Taint> {
    if !is_framework_state_source(db, fqcn, method_lower) {
        return None;
    }
    let literal_arg = |index: usize| match args
        .get(index)
        .and_then(|a| a.value())
        .map(|v| &unwrap_parens(v).kind)
    {
        Some(ExprKind::String(s)) => Some(s.as_str().to_ascii_lowercase()),
        _ => None,
    };
    if method_lower == "getstate" {
        let key = literal_arg(0)?;
        let request_key = (key.starts_with("filter.") || key.starts_with("list."))
            && !JOOMLA_VALIDATED_LIST_STATE.contains(&key.as_str())
            && !populated_from_filtered_read(db, fqcn, &key);
        return request_key.then_some(Taint::ALL);
    }
    let filtered = literal_arg(3).is_some_and(|filter| is_filtering_input_type(&filter));
    Some(if filtered { Taint::NONE } else { Taint::ALL })
}

/// A Joomla input filter type leaving a number, a boolean or `[A-Za-z0-9._-]`.
pub fn is_filtering_input_type(filter: &str) -> bool {
    matches!(
        filter.to_ascii_lowercase().as_str(),
        "int"
            | "integer"
            | "uint"
            | "float"
            | "double"
            | "bool"
            | "boolean"
            | "cmd"
            | "word"
            | "alnum"
    )
}

/// Whether the model's `populateState()` sets state `key` only from filtered request reads.
fn populated_from_filtered_read(db: &dyn crate::db::MirDatabase, fqcn: &str, key: &str) -> bool {
    let Some((owner, method)) = crate::db::find_method_respecting_precedence(
        db,
        crate::db::Fqcn::from_str(db, fqcn),
        "populatestate",
    ) else {
        return false;
    };
    let Some(file) = method
        .location
        .as_ref()
        .and_then(|loc| db.lookup_source_file(loc.file.as_ref()))
    else {
        return false;
    };
    crate::db::model_state::file_filtered_model_state(db, file)
        .get(&mir_types::Name::new(&owner))
        .is_some_and(|keys| keys.iter().any(|k| k.as_ref() == key))
}

/// `$request['name']` reads input through `offsetGet` on a Laravel or WordPress REST request.
pub(super) fn reads_input_by_offset(db: &dyn crate::db::MirDatabase, fqcn: &str) -> bool {
    is_laravel_request(db, fqcn) || crate::frameworks::wordpress::is_rest_request(db, fqcn)
}

/// `$request->name` and `$request['name']` read input through Laravel's `__get` and `offsetGet`.
pub(super) fn is_laravel_request(db: &dyn crate::db::MirDatabase, fqcn: &str) -> bool {
    const LARAVEL_REQUEST: &str = "Illuminate\\Http\\Request";
    fqcn.eq_ignore_ascii_case(LARAVEL_REQUEST)
        || crate::db::extends_or_implements(db, fqcn, LARAVEL_REQUEST)
}

/// `getenv('HTTP_X')` reads a request header under CGI.
pub fn reads_request_header_env(fn_name_lower: &str, args: &[php_ast::owned::Arg]) -> bool {
    fn_name_lower == "getenv"
        && args
            .first()
            .and_then(|a| a.value())
            .is_some_and(starts_with_header_prefix)
}

/// Builtins whose result is request data.
pub fn is_source_function(fn_name_lower: &str) -> bool {
    matches!(
        fn_name_lower,
        "getallheaders" | "apache_request_headers" | "filter_input" | "filter_input_array"
    )
}

/// `file_get_contents('php://input')` and friends read the raw request body.
pub(super) fn reads_raw_request_body(
    fn_name_lower: &str,
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
) -> bool {
    matches!(
        fn_name_lower,
        "file_get_contents" | "fopen" | "file" | "readfile" | "stream_get_contents"
    ) && args
        .first()
        .and_then(|a| a.value())
        .is_some_and(|path| names_raw_request_body(path, ctx))
}

/// `'php://input'`, or a local only ever holding it.
pub(super) fn names_raw_request_body(path: &Expr, ctx: &FlowState) -> bool {
    let is_input = |s: &str| s.eq_ignore_ascii_case("php://input");
    match &unwrap_parens(path).kind {
        ExprKind::String(path) => is_input(path.as_str()),
        ExprKind::Variable(name) => {
            let ty = ctx.get_var(name);
            ty.types
                .iter()
                .any(|a| matches!(a, mir_types::Atomic::TLiteralString(s) if is_input(s)))
        }
        _ => false,
    }
}

/// `new SplFileObject('php://input')` opens the raw request body.
pub(super) fn opens_raw_request_body(
    new: &php_ast::owned::NewExpr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> bool {
    new.class
        .kind
        .resolve_name_ref(db, file)
        .is_some_and(|class| {
            class
                .trim_start_matches('\\')
                .eq_ignore_ascii_case("SplFileObject")
        })
        && new
            .args
            .first()
            .and_then(|a| a.value())
            .is_some_and(|path| names_raw_request_body(path, ctx))
}

/// Console input classes, with the methods returning what the user passed or typed.
const CLI_INPUT_METHODS: &[(&str, &[&str])] = &[
    (
        "Symfony\\Component\\Console\\Input\\InputInterface",
        &[
            "getargument",
            "getarguments",
            "getoption",
            "getoptions",
            "getfirstargument",
            "getparameteroption",
        ],
    ),
    (
        "Symfony\\Component\\Console\\Helper\\QuestionHelper",
        &["ask"],
    ),
    (
        "Symfony\\Component\\Console\\Style\\StyleInterface",
        &["ask", "askhidden", "choice"],
    ),
    (
        "Illuminate\\Console\\Command",
        &[
            "argument",
            "arguments",
            "option",
            "options",
            "ask",
            "secret",
            "anticipate",
            "askwithcompletion",
            "choice",
        ],
    ),
    (
        "Composer\\IO\\IOInterface",
        &["ask", "askandvalidate", "askandhideanswer", "select"],
    ),
];

/// With command-line input as a source: a console argument, option or answer, such as Symfony's
/// `$input->getArgument('path')` or Laravel's `$this->option('name')`.
pub fn is_cli_input_method(
    db: &dyn crate::db::MirDatabase,
    fqcn: &str,
    method_lower: &str,
) -> bool {
    db.cli_input_taint()
        && CLI_INPUT_METHODS.iter().any(|(class, methods)| {
            methods.contains(&method_lower)
                && (fqcn.eq_ignore_ascii_case(class)
                    || crate::db::extends_or_implements(db, fqcn, class))
        })
}

/// With command-line input as a source: `getopt()`, `readline()`, and reads of STDIN or
/// `php://stdin`.
pub fn reads_cli_input(
    db: &dyn crate::db::MirDatabase,
    fn_name_lower: &str,
    args: &[php_ast::owned::Arg],
) -> bool {
    if !db.cli_input_taint() {
        return false;
    }
    let first = args.first().and_then(|a| a.value()).map(|v| &v.kind);
    match fn_name_lower {
        "getopt" | "readline" => true,
        "fgets"
        | "fgetc"
        | "fread"
        | "fgetcsv"
        | "fscanf"
        | "stream_get_line"
        | "stream_get_contents" => {
            first.and_then(crate::ast_ext::NameBareExt::name_bare) == Some("STDIN")
        }
        "file_get_contents" | "file" => matches!(first,
            Some(ExprKind::String(path)) if path.as_str().eq_ignore_ascii_case("php://stdin")),
        _ => false,
    }
}

/// Command-line input: whoever runs the command already sets the process environment.
pub const CLI_INPUT_TAINT: Taint = Taint::ALL.without(Taint::ENV);

/// With command-line input as a source: `$argv`, or `$_SERVER['argv']` when `name` is `_SERVER`
/// and `key` is `argv`.
pub fn is_cli_argv(db: &dyn crate::db::MirDatabase, name: &str, key: Option<&str>) -> bool {
    db.cli_input_taint()
        && match key {
            None => name == "argv",
            Some(key) => name == "_SERVER" && key == "argv",
        }
}

/// Functions returning a socket remote clients connect or send to, so they choose what it reads.
pub fn opens_client_connection(fn_name_lower: &str) -> bool {
    matches!(
        fn_name_lower,
        "stream_socket_accept" | "socket_accept" | "stream_socket_server"
    )
}

/// A read from a socket a client connected to: `fgets($conn)` on a `stream_socket_accept()`
/// result, or any socket read in a body that accepts client connections.
pub(super) fn reads_client_connection(
    fn_name_lower: &str,
    args: &[php_ast::owned::Arg],
    ctx: &crate::flow_state::FlowState,
) -> bool {
    matches!(
        fn_name_lower,
        "fread"
            | "fgets"
            | "fgetc"
            | "fgetcsv"
            | "stream_get_contents"
            | "stream_get_line"
            | "stream_socket_recvfrom"
            | "socket_read"
    ) && (ctx.accepts_clients
        || matches!(
            args.first().and_then(|a| a.value()).map(|v| &v.kind),
            Some(ExprKind::Variable(handle))
                if ctx.has_value_origin(handle, crate::flow_state::ValueOrigin::ClientConnection)
        ))
}

/// The literal rules array of a Laravel validation of the request: `$request->validate([...])`,
/// or a controller's `$this->validate($request, [...])`.
pub fn laravel_validation_rules<'e>(
    object: &Expr,
    method: &Expr,
    args: &'e [php_ast::owned::Arg],
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<&'e Expr> {
    let ExprKind::Identifier(name) = &method.kind else {
        return None;
    };
    if !name.eq_ignore_ascii_case("validate") {
        return None;
    }
    let rules = if matches!(&object.kind, ExprKind::Variable(v) if v.trim_start_matches('$') == "this")
    {
        let class = ctx.self_fqcn.as_deref()?;
        if !crate::db::extends_or_implements(db, class, "Illuminate\\Routing\\Controller") {
            return None;
        }
        args.get(1)?.value()?
    } else {
        let receiver =
            crate::expr::assignment::resolve_chained_receiver_type(object, ctx, db, file)?;
        let request = receiver.types.iter().any(|atom| match atom {
            mir_types::Atomic::TNamedObject { fqcn, .. } => {
                crate::db::extends_or_implements(db, fqcn, "Illuminate\\Http\\Request")
            }
            _ => false,
        });
        if !request {
            return None;
        }
        args.first()?.value()?
    };
    matches!(rules.kind, ExprKind::Array(_)).then_some(rules)
}

/// Per-key taint of the validated input a Laravel call returns: `validate()` of the request, a form
/// request's `validated()`, or a validator's `validate()` or `validated()`.
pub fn validated_call_keys(
    object: &Expr,
    method: &Expr,
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<crate::flow_state::KeyTaint> {
    if let Some(rules) = laravel_validation_rules(object, method, args, ctx, db, file) {
        return Some(validated_key_taints(rules));
    }
    let ExprKind::Identifier(name) = &method.kind else {
        return None;
    };
    if !args.is_empty()
        || !(name.eq_ignore_ascii_case("validated") || name.eq_ignore_ascii_case("validate"))
    {
        return None;
    }
    if let Some(rules) = validator_rules(unwrap_parens(object), db, file) {
        return Some(validated_key_taints(rules));
    }
    let receiver = crate::expr::assignment::resolve_chained_receiver_type(object, ctx, db, file)?;
    receiver.types.iter().find_map(|atom| {
        let mir_types::Atomic::TNamedObject { fqcn, .. } = atom else {
            return None;
        };
        if name.eq_ignore_ascii_case("validated") {
            if let Some(rules) = crate::frameworks::laravel::form_request_rules(db, fqcn) {
                return Some(rules.validated.clone());
            }
        }
        // `validated()` throws unless the rules pass, so a pending validator's keys count too.
        crate::db::extends_or_implements(db, fqcn, LARAVEL_VALIDATOR).then(|| {
            crate::flow_state::KeyTaint {
                rest: Taint::ALL,
                keys: ctx
                    .validated_input
                    .iter()
                    .chain(ctx.pending_validation.iter())
                    .map(|(key, safe)| (*key, Taint::ALL.without(*safe)))
                    .collect(),
                spread: Taint::NONE,
                rest_parts: Taint::NONE,
            }
        })
    })
}

const LARAVEL_VALIDATOR: &str = "Illuminate\\Contracts\\Validation\\Validator";

/// The literal rules of `Validator::make($data, [...])` or `validator($data, [...])`.
pub fn validator_rules<'e>(
    call: &'e Expr,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<&'e Expr> {
    match &call.kind {
        ExprKind::StaticMethodCall(smc) => {
            let ExprKind::Identifier(method) = &smc.method.kind else {
                return None;
            };
            let class = smc.class.kind.resolve_name_ref(db, file)?;
            is_validator_make(&class, &method.to_ascii_lowercase())
                .then(|| validation_rules_arg(&smc.args))
                .flatten()
        }
        ExprKind::FunctionCall(fc)
            if fc
                .name
                .kind
                .name_bare()
                .is_some_and(|n| n.eq_ignore_ascii_case("validator")) =>
        {
            validation_rules_arg(&fc.args)
        }
        _ => None,
    }
}

/// `Validator::make()` through Laravel's facade or its global alias.
pub fn is_validator_make(class: &str, method_lower: &str) -> bool {
    method_lower == "make"
        && matches!(
            class.trim_start_matches('\\'),
            "Illuminate\\Support\\Facades\\Validator" | "Validator"
        )
}

/// The literal rules array a validator factory takes second.
pub fn validation_rules_arg(args: &[php_ast::owned::Arg]) -> Option<&Expr> {
    let rules = args.get(1)?.value()?;
    matches!(rules.kind, ExprKind::Array(_)).then_some(rules)
}

/// Taint of what a Laravel `validate()` call returns: the validated keys, each stripped of
/// the kinds its rules make it safe for.
pub fn validated_key_taints(rules: &Expr) -> crate::flow_state::KeyTaint {
    let mut keys = crate::flow_state::KeyTaint::default();
    let ExprKind::Array(elements) = &rules.kind else {
        return keys;
    };
    let safe = crate::taint_guard::laravel_rule_safe_kinds(rules);
    for element in elements.iter() {
        let Some(ExprKind::String(key)) = element.key.as_ref().map(|k| &k.kind) else {
            keys.rest = Taint::ALL;
            continue;
        };
        let key = key.as_str();
        let top = key.split('.').next().unwrap_or_default();
        let name = mir_types::Name::new(top);
        let kept = safe
            .iter()
            .find(|(k, _)| *k == name && !key.contains('.'))
            .map_or(Taint::ALL, |(_, safe)| Taint::ALL.without(*safe));
        keys.set(name, keys.get(name) | kept);
    }
    keys
}

/// Kinds a read of request input key `key` is safe for after a Laravel validation accepted it.
pub fn validated_input_safe_kinds(ctx: &FlowState, key: Option<&Expr>) -> Taint {
    let Some(ExprKind::String(key)) = key.map(|k| &k.kind) else {
        return Taint::NONE;
    };
    ctx.validated_input
        .iter()
        .find(|(k, _)| k.as_str() == key.as_str())
        .map_or(Taint::NONE, |(_, safe)| *safe)
}

/// A form request parameter arrives validated: remember the keys its `rules()` made safe.
pub fn seed_form_request_rules(
    ctx: &mut FlowState,
    params: &[mir_codebase::DeclaredParam],
    db: &dyn crate::db::MirDatabase,
) {
    for param in params {
        let ty = ctx.get_var(param.name.as_str());
        for atom in &ty.types {
            let mir_types::Atomic::TNamedObject { fqcn, .. } = atom else {
                continue;
            };
            let Some(rules) = crate::frameworks::laravel::form_request_rules(db, fqcn) else {
                continue;
            };
            let validated = std::sync::Arc::make_mut(&mut ctx.validated_input);
            for (key, kinds) in &rules.safe {
                match validated.iter_mut().find(|(k, _)| k == key) {
                    Some((_, existing)) => *existing |= *kinds,
                    None => validated.push((*key, *kinds)),
                }
            }
        }
    }
}

/// After a Laravel validation of the request passes, remember the keys its rules made safe.
pub fn record_validated_input(ctx: &mut FlowState, rules: &Expr) {
    let safe = crate::taint_guard::laravel_rule_safe_kinds(rules);
    add_safe_keys(std::sync::Arc::make_mut(&mut ctx.validated_input), safe);
}

/// A validator built with `Validator::make()` or `validator()` checks nothing until it is asked:
/// remember its rules until then.
pub fn record_pending_validation(ctx: &mut FlowState, rules: &Expr) {
    let safe = crate::taint_guard::laravel_rule_safe_kinds(rules);
    add_safe_keys(std::sync::Arc::make_mut(&mut ctx.pending_validation), safe);
}

/// A pending validator passed: `validate()` or `validated()` returned, or `fails()` was false.
pub fn accept_pending_validation(ctx: &mut FlowState) {
    if ctx.pending_validation.is_empty() {
        return;
    }
    let pending = std::mem::take(std::sync::Arc::make_mut(&mut ctx.pending_validation));
    add_safe_keys(std::sync::Arc::make_mut(&mut ctx.validated_input), pending);
}

/// On the branch where `$validator->fails()` is false or `passes()` is true, its rules hold.
pub fn accept_validator_check(cond: &Expr, holds: bool, ctx: &mut FlowState) {
    let (ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc)) = &cond.kind else {
        return;
    };
    let ExprKind::Identifier(name) = &mc.method.kind else {
        return;
    };
    let passed = (name.eq_ignore_ascii_case("fails") && !holds)
        || (name.eq_ignore_ascii_case("passes") && holds);
    if passed && mc.args.is_empty() {
        accept_pending_validation(ctx);
    }
}

/// A Laravel validator, whose `validate()` and `validated()` throw unless its rules pass.
pub fn is_laravel_validator(db: &dyn crate::db::MirDatabase, fqcn: &str) -> bool {
    fqcn.eq_ignore_ascii_case(LARAVEL_VALIDATOR)
        || crate::db::extends_or_implements(db, fqcn, LARAVEL_VALIDATOR)
}

fn add_safe_keys(target: &mut Vec<(mir_types::Name, Taint)>, safe: Vec<(mir_types::Name, Taint)>) {
    for (key, kinds) in safe {
        match target.iter_mut().find(|(k, _)| *k == key) {
            Some((_, existing)) => *existing |= kinds,
            None => target.push((key, kinds)),
        }
    }
}
