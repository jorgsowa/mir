use super::*;
use crate::ast_ext::ArgExt as _;
use crate::ast_ext::ByteStringExt as _;
use crate::ast_ext::NameBareExt as _;

/// A value of this type can't carry an injection payload: numbers, booleans,
/// numeric strings, or string literals the program itself spells out (e.g. after
/// `is_numeric($x)` or `in_array($x, ['a', 'b'], true)` narrowing).
pub fn is_injection_safe_type(ty: &mir_types::Type) -> bool {
    use mir_types::Atomic;
    !ty.types.is_empty()
        && ty.types.iter().all(|a| {
            matches!(
                a,
                Atomic::TInt
                    | Atomic::TLiteralInt(_)
                    | Atomic::TIntRange { .. }
                    | Atomic::TPositiveInt
                    | Atomic::TNegativeInt
                    | Atomic::TNonNegativeInt
                    | Atomic::TRefinedInt(_)
                    | Atomic::TFloat
                    | Atomic::TIntegralFloat
                    | Atomic::TLiteralFloat(..)
                    | Atomic::TBool
                    | Atomic::TTrue
                    | Atomic::TFalse
                    | Atomic::TNull
                    | Atomic::TNumeric
                    | Atomic::TNumericString
                    | Atomic::TLiteralString(_)
            )
        })
}

/// Objects that can't become a string or hand out elements: their data lives in their properties.
pub(crate) fn is_opaque_object_type(
    db: &dyn crate::db::MirDatabase,
    file: &str,
    ty: &mir_types::Type,
) -> bool {
    use mir_types::Atomic;
    !ty.types.is_empty()
        && ty.types.iter().all(|a| {
            let Atomic::TNamedObject { fqcn, .. } = a else {
                return false;
            };
            let resolved = crate::db::resolve_name(db, file, fqcn);
            crate::db::class_exists(db, &resolved)
                && !["Stringable", "Traversable", "ArrayAccess", "Throwable"]
                    .iter()
                    .any(|iface| crate::db::extends_or_implements(db, &resolved, iface))
                && !crate::db::has_method_in_chain(db, &resolved, "__toString")
                && !crate::db::has_method_in_chain(db, &resolved, "__call")
                && !crate::db::has_method_in_chain(db, &resolved, "__get")
        })
}

/// Whether every array shape `ty` can be holds an injection-safe value at `key`.
pub(super) fn shape_entry_is_safe(ty: &mir_types::Type, key: mir_types::Name) -> bool {
    use mir_types::atomic::ArrayKey;
    !ty.types.is_empty()
        && ty.types.iter().all(|atom| match atom {
            mir_types::Atomic::TKeyedArray { properties, .. } => properties
                .iter()
                .find(|(k, _)| match k {
                    ArrayKey::String(s) => s.as_ref() == key.as_str(),
                    ArrayKey::Int(i) => i.to_string() == key.as_str(),
                })
                .is_some_and(|(_, prop)| is_injection_safe_type(&prop.ty)),
            _ => false,
        })
}

/// Whether a flags expression includes the constant `flag` (`A | B`).
pub(super) fn has_flag(expr: &Expr, flag: &str) -> bool {
    match &expr.kind {
        ExprKind::Name(_) => expr.kind.name_bare() == Some(flag),
        ExprKind::Binary(op) if op.op == php_ast::ast::BinaryOp::BitwiseOr => {
            has_flag(&op.left, flag) || has_flag(&op.right, flag)
        }
        ExprKind::Parenthesized(inner) => has_flag(inner, flag),
        _ => false,
    }
}

/// Taint of a `filter_var()`/`filter_input()` result: validating filters
/// (`FILTER_VALIDATE_INT`, …) leave nothing injectable, escaping ones remove
/// their own kind, everything else passes the input through.
pub(super) fn filter_call_taint(
    fn_name_lower: &str,
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<Taint> {
    let arg = |i: usize, name: &str| {
        args.iter()
            .find(|a| a.name.as_ref().is_some_and(|n| n.last_part() == name))
            .or_else(|| args.get(i).filter(|a| a.name.is_none()))
            .and_then(|a| a.value())
    };
    let taint_of = |v: Option<&Expr>| v.map_or(Taint::NONE, |v| expr_taint(v, ctx, db, file));
    let values = crate::security_value::Values { ctx, db, file };
    let (input, filter) = match fn_name_lower {
        "filter_var" => (taint_of(arg(0, "value")), arg(1, "filter")),
        "filter_input" => (Taint::ALL, arg(2, "filter")),
        "filter_var_array" => {
            let input = taint_of(arg(0, "array"));
            return Some(filter_definition_taint(input, arg(1, "options"), &values));
        }
        "filter_input_array" => {
            return Some(filter_definition_taint(
                Taint::ALL,
                arg(1, "options"),
                &values,
            ));
        }
        _ => return None,
    };
    let is_callback = filter.is_some_and(|f| {
        f.kind
            .name_bare()
            .is_some_and(|name| name.eq_ignore_ascii_case("FILTER_CALLBACK"))
    });
    let options = if fn_name_lower == "filter_var" {
        arg(2, "options")
    } else {
        arg(3, "options")
    };
    if is_callback {
        return Some(input.without(callback_filter_kinds(options)));
    }
    Some(filter.map_or(input, |f| named_filter_taint(input, f, options, &values)))
}

/// Kinds the sanitizing builtin named in `['options' => 'htmlspecialchars']` removes.
fn callback_filter_kinds(options: Option<&Expr>) -> Taint {
    let Some(ExprKind::Array(options)) = options.map(|o| &o.kind) else {
        return Taint::NONE;
    };
    options
        .iter()
        .find_map(
            |el| match (el.key.as_ref().map(|k| &k.kind), &el.value().kind) {
                (Some(ExprKind::String(key)), ExprKind::String(name))
                    if key.as_str() == "options" =>
                {
                    sanitized_kinds(&crate::util::php_ident_lowercase(name.as_str()))
                }
                _ => None,
            },
        )
        .unwrap_or(Taint::NONE)
}

/// Taint of the `filter_*_array()` result for a definition: one filter for every element, or an
/// array holding a filter, or `['filter' => FILTER_X, ...]`, per key.
fn filter_definition_taint(
    input: Taint,
    definition: Option<&Expr>,
    values: &crate::security_value::Values,
) -> Taint {
    let Some(definition) = definition else {
        return input;
    };
    let ExprKind::Array(entries) = &definition.kind else {
        return named_filter_taint(input, definition, None, values);
    };
    entries.iter().fold(Taint::NONE, |acc, entry| {
        let (filter, options) = match &entry.value().kind {
            ExprKind::Array(_) => (array_entry(entry.value(), "filter"), Some(entry.value())),
            _ => (Some(entry.value()), None),
        };
        acc | filter.map_or(input, |f| named_filter_taint(input, f, options, values))
    })
}

/// The value under string key `key` of a literal array.
fn array_entry<'e>(array: &'e Expr, key: &str) -> Option<&'e Expr> {
    let ExprKind::Array(entries) = &array.kind else {
        return None;
    };
    entries.iter().find_map(|entry| {
        matches!(
            entry.key.as_ref().map(|k| &k.kind),
            Some(ExprKind::String(k)) if k.as_str() == key
        )
        .then(|| entry.value())
    })
}

/// Whether filter options (a flags value or `['flags' => ...]`) reject private and reserved IPs.
fn rejects_internal_ips(options: Option<&Expr>, values: &crate::security_value::Values) -> bool {
    use crate::security_value::Value;
    const NO_RES_RANGE: i64 = 4_194_304;
    const NO_PRIV_RANGE: i64 = 8_388_608;
    const GLOBAL_RANGE: i64 = 536_870_912;
    let Some(options) = options else {
        return false;
    };
    let flags = array_entry(options, "flags").unwrap_or(options);
    let named = has_flag(flags, "FILTER_FLAG_GLOBAL_RANGE")
        || (has_flag(flags, "FILTER_FLAG_NO_PRIV_RANGE")
            && has_flag(flags, "FILTER_FLAG_NO_RES_RANGE"));
    let resolved = match values.of(options) {
        Some(Value::Int(bits)) => Some(bits),
        Some(array @ Value::Array(_)) => array.entry("flags").flatten().and_then(Value::as_int),
        _ => None,
    };
    named
        || resolved.is_some_and(|bits| {
            bits & GLOBAL_RANGE != 0 || (bits & NO_PRIV_RANGE != 0 && bits & NO_RES_RANGE != 0)
        })
}

fn named_filter_taint(
    input: Taint,
    filter: &Expr,
    options: Option<&Expr>,
    values: &crate::security_value::Values,
) -> Taint {
    let Some(filter_name) = filter.kind.name_bare().map(str::to_ascii_uppercase) else {
        return input;
    };
    let removed = match filter_name.as_str() {
        "FILTER_VALIDATE_INT"
        | "FILTER_VALIDATE_FLOAT"
        | "FILTER_VALIDATE_BOOLEAN"
        | "FILTER_VALIDATE_BOOL"
        | "FILTER_VALIDATE_MAC"
        | "FILTER_SANITIZE_NUMBER_INT"
        | "FILTER_SANITIZE_NUMBER_FLOAT" => Taint::ALL,
        // A valid IP can still name a loopback, private or cloud metadata address.
        "FILTER_VALIDATE_IP" if !rejects_internal_ips(options, values) => {
            Taint::ALL.without(Taint::SSRF)
        }
        "FILTER_VALIDATE_IP" => Taint::ALL,
        "FILTER_SANITIZE_SPECIAL_CHARS"
        | "FILTER_SANITIZE_FULL_SPECIAL_CHARS"
        // Strips tags and encodes quotes.
        | "FILTER_SANITIZE_STRING"
        | "FILTER_SANITIZE_STRIPPED" => Taint::HTML,
        "FILTER_SANITIZE_ADD_SLASHES" => sanitized_kinds("addslashes").unwrap_or(Taint::NONE),
        "FILTER_SANITIZE_ENCODED" => sanitized_kinds("urlencode").unwrap_or(Taint::NONE),
        _ => Taint::NONE,
    };
    input.without(removed)
}

/// Taint kinds a sanitizing builtin removes from its arguments' taint.
pub(super) fn sanitized_kinds(fn_name_lower: &str) -> Option<Taint> {
    Some(match fn_name_lower {
        "htmlspecialchars" | "htmlentities" | "strip_tags" => Taint::HTML,
        // Quotes are escaped, not added: safe only inside an SQL literal.
        "addslashes"
        | "mysqli_real_escape_string"
        | "mysqli_escape_string"
        | "mysql_real_escape_string"
        | "mysql_escape_string"
        | "pg_escape_string"
        | "pg_escape_bytea"
        | "sqlite_escape_string"
        | "db2_escape_string" => Taint::SQL_QUOTED,
        "mysqli_quote_string" | "pg_escape_literal" | "pg_escape_identifier" => Taint::SQL,
        "escapeshellarg" | "escapeshellcmd" => Taint::SHELL,
        "ldap_escape" => Taint::LDAP,
        "preg_quote" => Taint::REGEX,
        // Output is a PHP literal that evaluates back to the value.
        "var_export" => Taint::EVAL,
        // Strips directory components, so the value can't traverse out of its directory.
        "basename" => Taint::FILE,
        // Output is limited to `[A-Za-z0-9%+._~-]`.
        "urlencode" | "rawurlencode" | "http_build_query" => {
            Taint::HTML
                | Taint::SQL
                | Taint::SHELL
                | Taint::HEADER
                | Taint::COOKIE
                | Taint::LDAP
                | Taint::XPATH
                | Taint::EVAL
        }
        // Output is limited to `[A-Za-z0-9+/=]`.
        "base64_encode" => Taint::HTML | Taint::HEADER | Taint::COOKIE | Taint::EVAL,
        // Reversible: a kind stays so that a decoder finds the value tainted.
        "bin2hex" => Taint::ALL.without(Taint::LLM_PROMPT),
        "md5" | "sha1" | "crc32" | "hash" | "hash_hmac" | "password_hash" | "dechex" | "decbin"
        | "decoct" | "number_format" | "uniqid" | "abs" | "round" | "floor" | "ceil" => Taint::ALL,
        _ => return None,
    })
}

/// Arguments a builtin that [`sanitized_kinds`] clears still copies into its result.
pub(super) fn surviving_args<'e>(
    fn_name_lower: &str,
    args: &'e [php_ast::owned::Arg],
) -> &'e [php_ast::owned::Arg] {
    let raw_output = |index: usize| {
        matches!(
            args.get(index).and_then(|a| a.value()).map(|v| &v.kind),
            Some(ExprKind::Bool(true))
        )
    };
    let (start, end) = match fn_name_lower {
        "md5" | "sha1" if raw_output(1) => (0, 1),
        "hash" if raw_output(2) => (1, 2),
        "hash_hmac" if raw_output(3) => (1, 2),
        "uniqid" => (0, 1),
        "number_format" => (2, 4),
        _ => return &[],
    };
    &args[start.min(args.len())..end.min(args.len())]
}

/// Whether the literal text opens with `http(s)://host/` (or `ftp(s)`), fixing scheme and host
/// so whatever is appended lands in the path or query. `host` must end at a `/`, `?` or `#`.
fn is_fixed_url_origin(literal: &str) -> bool {
    let Some((scheme, rest)) = literal.split_once("://") else {
        return false;
    };
    if !["http", "https", "ftp", "ftps"]
        .iter()
        .any(|s| scheme.eq_ignore_ascii_case(s))
    {
        return false;
    }
    match rest.find(['/', '?', '#']) {
        Some(end) => {
            let host = &rest[..end];
            !host.is_empty() && !host.contains(['@', '\\', ' '])
        }
        None => false,
    }
}

/// Whether the expression is a string that starts with a fixed `scheme://host/` origin.
pub fn starts_with_fixed_url_origin(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> bool {
    let all_literals_fixed = |ty: &mir_types::Type| {
        !ty.types.is_empty()
            && ty.types.iter().all(
                |a| matches!(a, mir_types::Atomic::TLiteralString(s) if is_fixed_url_origin(s)),
            )
    };
    match &expr.kind {
        ExprKind::String(s) => is_fixed_url_origin(s.as_str()),
        ExprKind::Parenthesized(inner) => starts_with_fixed_url_origin(inner, ctx, db, file),
        ExprKind::Binary(b) if matches!(b.op, php_ast::ast::BinaryOp::Concat) => {
            starts_with_fixed_url_origin(&b.left, ctx, db, file)
        }
        ExprKind::Variable(name) => all_literals_fixed(&ctx.get_var(name)),
        ExprKind::Name(_) | ExprKind::ClassConstAccess(_) => {
            crate::expr::constant_expr_type(expr, ctx, db, file)
                .is_some_and(|ty| all_literals_fixed(&ty))
        }
        ExprKind::FunctionCall(fc)
            if fc
                .name
                .kind
                .name_bare()
                .is_some_and(|n| n.eq_ignore_ascii_case("sprintf")) =>
        {
            match fc.args.first().and_then(|a| a.value()).map(|f| &f.kind) {
                Some(ExprKind::String(format)) => format
                    .as_str()
                    .split('%')
                    .next()
                    .is_some_and(is_fixed_url_origin),
                _ => false,
            }
        }
        ExprKind::InterpolatedString(_) | ExprKind::Heredoc(_) => {
            // Adjacent literal parts form one run; stop at the first interpolation.
            let mut prefix = String::new();
            for part in crate::ast_ext::StringPartsExt::string_parts(&expr.kind) {
                match part {
                    StringPart::Literal(l) => prefix.push_str(l.as_str()),
                    _ => break,
                }
            }
            is_fixed_url_origin(&prefix)
        }
        _ => false,
    }
}

/// Whether a concatenation's literal text holds a `?` or `#`: what is appended after it lands
/// in the URL's query or fragment, where it can't change the host.
pub fn has_url_query_delimiter(expr: &Expr) -> bool {
    let is_delimited = |text: &str| text.contains(['?', '#']);
    match &expr.kind {
        ExprKind::String(s) => is_delimited(s.as_str()),
        ExprKind::Parenthesized(inner) => has_url_query_delimiter(inner),
        ExprKind::Binary(b) if matches!(b.op, php_ast::ast::BinaryOp::Concat) => {
            has_url_query_delimiter(&b.left) || has_url_query_delimiter(&b.right)
        }
        ExprKind::InterpolatedString(_) | ExprKind::Heredoc(_) => {
            crate::ast_ext::StringPartsExt::string_parts(&expr.kind)
                .iter()
                .any(|part| matches!(part, StringPart::Literal(l) if is_delimited(l.as_str())))
        }
        _ => false,
    }
}

/// How many values a `sprintf()` format places before its first `?` or `#`; the rest land in the
/// URL's query or fragment.
pub fn sprintf_values_before_url_query(format: &str) -> Option<usize> {
    let end = format.find(['?', '#'])?;
    if format.contains('$') {
        return None;
    }
    let head = format[..end].replace("%%", "");
    Some(head.matches('%').count())
}

/// Taint kinds a decoding builtin restores on already-tainted input.
pub(super) fn unescaped_kinds(fn_name_lower: &str) -> Option<Taint> {
    Some(match fn_name_lower {
        "html_entity_decode" | "htmlspecialchars_decode" => Taint::HTML,
        "stripslashes" | "stripcslashes" => Taint::SQL,
        "urldecode"
        | "rawurldecode"
        | "base64_decode"
        | "hex2bin"
        | "convert_uudecode"
        | "quoted_printable_decode"
        | "json_decode" => Taint::ALL,
        _ => return None,
    })
}

/// Taint kinds a literal replacement restores by decoding what an escaper encoded:
/// `str_replace('&lt;', '<', $s)` undoes `htmlspecialchars()`, and `str_replace("\\'", "'", $s)`
/// undoes `addslashes()`.
pub(super) fn replacement_restored_kinds(
    fn_name_lower: &str,
    args: &[php_ast::owned::Arg],
) -> Option<Taint> {
    if args.iter().any(|a| a.unpack() || a.name.is_some()) {
        return None;
    }
    let value = |i: usize| args.get(i).and_then(|a| a.value()).map(unwrap_parens);
    let literal = |e: &Expr| match &e.kind {
        ExprKind::String(s) => Some(s.as_str().to_string()),
        _ => None,
    };
    let literals = |e: &Expr| -> Option<Vec<String>> {
        match &e.kind {
            ExprKind::Array(items) => items
                .iter()
                .map(|item| literal(unwrap_parens(item.value())))
                .collect(),
            _ => literal(e).map(|s| vec![s]),
        }
    };
    let pairs: Vec<(String, String)> = match fn_name_lower {
        "str_replace" | "str_ireplace" | "preg_replace" => {
            let search = literals(value(0)?)?;
            let replace = literals(value(1)?)?;
            let single = matches!(value(1)?.kind, ExprKind::String(_));
            search
                .into_iter()
                .enumerate()
                .map(|(i, s)| {
                    let r = if single {
                        replace[0].clone()
                    } else {
                        replace.get(i).cloned().unwrap_or_default()
                    };
                    (s, r)
                })
                .collect()
        }
        "strtr" if args.len() == 3 => {
            let from = literal(value(1)?)?;
            let to = literal(value(2)?)?;
            from.chars()
                .zip(to.chars())
                .map(|(f, t)| (f.to_string(), t.to_string()))
                .collect()
        }
        "strtr" if args.len() == 2 => {
            let ExprKind::Array(items) = &value(1)?.kind else {
                return None;
            };
            items
                .iter()
                .map(|item| {
                    let key = literal(unwrap_parens(item.key.as_ref()?))?;
                    Some((key, literal(unwrap_parens(item.value()))?))
                })
                .collect::<Option<_>>()?
        }
        _ => return None,
    };
    let mut restored = Taint::NONE;
    for (search, replace) in &pairs {
        if search.contains('&') && replace.contains(['<', '>', '"', '\'']) {
            restored |= Taint::HTML;
        }
        // A backslash in a regex pattern is syntax, not an escape.
        let regex = fn_name_lower == "preg_replace";
        if !regex
            && ((search.contains('\\') && !replace.contains('\\'))
                || (search.contains("''") && replace == "'"))
        {
            restored |= Taint::SQL;
        }
    }
    (!restored.is_empty()).then_some(restored)
}

/// Methods whose result comes from server-side state or the arguments, never from the receiver's tainted data.
pub(super) fn result_ignores_receiver(
    db: &dyn crate::db::MirDatabase,
    fqcn: &str,
    method_lower: &str,
) -> bool {
    let is_a = |base: &str| {
        fqcn.eq_ignore_ascii_case(base) || crate::db::extends_or_implements(db, fqcn, base)
    };
    // A date renders through the format argument; the parsed input is never echoed.
    if matches!(
        method_lower,
        "format" | "gettimezone" | "getname" | "getoffset" | "gettimestamp"
    ) && ["DateTimeInterface", "DateInterval", "DateTimeZone"]
        .iter()
        .any(|base| is_a(base))
    {
        return true;
    }
    matches!(
        method_lower,
        "hashname"
            | "store"
            | "storeas"
            | "storepublicly"
            | "storepubliclyas"
            | "getrealpath"
            | "getpathname"
            | "getpath"
            | "path"
    ) && is_a("Symfony\\Component\\HttpFoundation\\File\\UploadedFile")
}

const SYMFONY_PARAMETER_BAG: &str = "Symfony\\Component\\HttpFoundation\\ParameterBag";

const JOOMLA_DATABASE_DRIVERS: &[&str] = &[
    "Joomla\\Database\\DatabaseDriver",
    "Joomla\\Database\\DatabaseInterface",
    "JDatabaseDriver",
    "JDatabase",
];

/// Joomla's database driver, whose `escape()` escapes quotes only.
pub fn is_joomla_database_driver(db: &dyn crate::db::MirDatabase, fqcn: &str) -> bool {
    JOOMLA_DATABASE_DRIVERS.iter().any(|base| {
        fqcn.eq_ignore_ascii_case(base) || crate::db::extends_or_implements(db, fqcn, base)
    })
}

/// Taint kinds an escaping or template-rendering method of a known class removes.
pub(super) fn sanitized_method_kinds(
    db: &dyn crate::db::MirDatabase,
    fqcn: &str,
    method_lower: &str,
) -> Option<Taint> {
    let is_a = |base: &str| {
        fqcn.eq_ignore_ascii_case(base) || crate::db::extends_or_implements(db, fqcn, base)
    };
    // These bag getters filter the value down to letters and digits.
    match method_lower {
        "getdigits" if is_a(SYMFONY_PARAMETER_BAG) => return Some(Taint::ALL),
        "getalnum" | "getalpha" if is_a(SYMFONY_PARAMETER_BAG) => {
            return Some(Taint::ALL.without(Taint::CALLABLE))
        }
        _ => {}
    }
    if let Some(kinds) = crate::frameworks::wordpress::wpdb_method_kinds(db, fqcn, method_lower) {
        return Some(kinds);
    }
    // Drupal's local stream wrappers resolve a `scheme://` URI only inside the wrapper's directory.
    if (method_lower == "normalizeuri"
        && is_a("Drupal\\Core\\StreamWrapper\\StreamWrapperManagerInterface"))
        || (method_lower == "builduri" && is_a("Drupal\\image\\ImageStyleInterface"))
    {
        return Some(Taint::FILE);
    }
    let escapes_sql = match method_lower {
        "quote" if is_a("PDO") => Some(Taint::SQL),
        "quote_string" if is_a("mysqli") => Some(Taint::SQL),
        "real_escape_string" | "escape_string" if is_a("mysqli") => Some(Taint::SQL_QUOTED),
        "escapestring" if is_a("SQLite3") => Some(Taint::SQL_QUOTED),
        // Joomla's `quote()` escapes and wraps in quotes; `quoteName()` doubles the name quote.
        "quote" | "q" | "quotename" | "qn" if is_joomla_database_driver(db, fqcn) => {
            Some(Taint::SQL)
        }
        // Joomla's `escape()` escapes quotes only.
        "escape" if is_joomla_database_driver(db, fqcn) => Some(Taint::SQL_QUOTED),
        _ => None,
    };
    if escapes_sql.is_some() {
        return escapes_sql;
    }
    let escapes_html = (matches!(
        method_lower,
        "escapehtml" | "escapehtmlattr" | "escapejs" | "escapecss" | "escapeurl"
    ) && (is_a("Laminas\\Escaper\\Escaper") || is_a("Zend\\Escaper\\Escaper")))
        || (method_lower == "purify" && is_a("HTMLPurifier"))
        || (matches!(method_lower, "sanitize" | "sanitizefor")
            && is_a("Symfony\\Component\\HtmlSanitizer\\HtmlSanitizerInterface"));
    if escapes_html {
        return Some(Taint::HTML);
    }
    // Twig autoescapes the variables it renders into the template.
    let renders_template = matches!(method_lower, "render" | "renderblock")
        && (is_a("Twig\\Environment") || is_a("Twig\\TemplateWrapper") || is_a("Twig\\Template"));
    renders_template.then_some(Taint::ALL)
}

/// Taint kinds a framework's static escaping helper removes from its first argument.
pub(super) fn sanitized_static_kinds(fqcn: &str, method_lower: &str) -> Option<Taint> {
    let class = fqcn.trim_start_matches('\\');
    let is = |name: &str| class.eq_ignore_ascii_case(name);
    Some(match method_lower {
        "filter" | "filteradmin" if is("Drupal\\Component\\Utility\\Xss") => Taint::HTML,
        "escape" | "filterbadprotocol" if is("Drupal\\Component\\Utility\\Html") => Taint::HTML,
        "filterbadprotocol" if is("Drupal\\Component\\Utility\\UrlHelper") => Taint::HTML,
        // Identifiers built from `[a-z0-9-_]` only.
        "getclass" | "getid" | "cleancssidentifier" if is("Drupal\\Component\\Utility\\Html") => {
            Taint::ALL
        }
        "slug" if is("Illuminate\\Support\\Str") => Taint::ALL,
        "clean" if is("Mews\\Purifier\\Facades\\Purifier") => Taint::HTML,
        // Collapses every run of dots to one, so no `..` is left; callers append it to a directory.
        "securepath" if is("PhpMyAdmin\\Core") => Taint::FILE,
        _ => return None,
    })
}

/// Methods whose first parameter must carry a MAC keyed with the app secret, so
/// the client can't choose what it decrypts to.
pub fn authenticates_payload(fqcn: &str, method_lower: &str) -> bool {
    fqcn.eq_ignore_ascii_case("Illuminate\\Encryption\\Encrypter")
        && matches!(method_lower, "decrypt" | "decryptstring")
}
