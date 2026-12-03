use super::*;
use crate::ast_ext::ArgExt as _;
use crate::ast_ext::ByteStringExt as _;
use crate::ast_ext::FunctionRefExt as _;
use crate::ast_ext::NameBareExt as _;
use crate::flow_state::ValueOrigin;
use std::sync::Arc;

/// Report a call target or class name chosen by user input (`$_GET['f']()`).
pub fn check_callable_target(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    target: &Expr,
    ctx: &FlowState,
    span: php_ast::Span,
) {
    let issue = mir_issues::IssueKind::TaintedCallable;
    if reaches_sink(
        target,
        Taint::CALLABLE,
        &issue,
        ctx,
        ea.db,
        &ea.file,
        ea.taint_summary,
    ) {
        ea.emit_taint(issue, span, target, Taint::CALLABLE, ctx);
    }
}

/// The sinks `@taint-sink` tags name, by position of the parameter they name.
pub(super) fn annotated_param_sinks(
    params: &[mir_codebase::DeclaredParam],
    sink_params: &[(std::sync::Arc<str>, std::sync::Arc<str>)],
) -> Vec<ParamSink> {
    sink_params
        .iter()
        .filter_map(|(name, kind)| {
            Some(ParamSink {
                param: params
                    .iter()
                    .position(|p| p.name.as_ref() == name.as_ref())?,
                // A quoted literal is the safe place for quote-escaped text.
                kinds: taint_sink_kind(kind).difference(Taint::SQL_UNQUOTED),
                issue: taint_sink_issue(kind),
                via: None,
                at: None,
            })
        })
        .collect()
}

/// Report arguments reaching a sink inside the callee: its `@taint-sink`
/// parameters and the sinks its inferred summary records.
#[allow(clippy::too_many_arguments)]
pub fn check_call_sinks(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    ctx: &FlowState,
    params: &[mir_codebase::DeclaredParam],
    args: &[php_ast::owned::Arg],
    arg_types: &[mir_types::Type],
    receiver: Option<&Expr>,
    sink_params: &[(std::sync::Arc<str>, std::sync::Arc<str>)],
    summary: impl FnOnce(&dyn crate::db::MirDatabase, &str) -> Option<TaintSummary>,
    span: php_ast::Span,
) {
    let forwarded = forwarded_args(args, ctx);
    let args = &*forwarded;
    // Types line up with the arguments as written only.
    let arg_types = if matches!(forwarded, std::borrow::Cow::Owned(_)) {
        &[]
    } else {
        arg_types
    };
    if params.len() >= 2 || params.iter().any(|p| p.is_variadic) {
        for spread in args.iter().filter(|a| a.unpack()).filter_map(|a| a.value()) {
            check_named_arg_spread(ea, spread, ctx, span);
        }
    }
    let annotated = annotated_param_sinks(params, sink_params);
    let mut callee = TaintSummary::default();
    if !demanding_taint(args_value_taint(args, ctx, ea.db, &ea.file), ctx).is_empty()
        || receiver_demands_summary(receiver, ctx, ea.db, &ea.file)
    {
        if let Some(summary) = summary(ea.db, &ea.file) {
            callee = summary;
        }
    }
    // Annotations name declared parameters; only the summary's slots may be labels.
    let unlabelled = TaintSummary::default();
    let sinks = annotated
        .iter()
        .map(|sink| (sink, &unlabelled))
        .chain(callee.param_sinks.iter().map(|sink| (sink, &callee)));
    let mut emitted: Vec<mir_issues::IssueKind> = Vec::new();
    if !callee.param_calls.is_empty() {
        super::callbacks::check_param_call_sinks(ea, ctx, &callee, params, args, receiver, span);
    }
    for (sink, labels) in sinks {
        let prop_element = labels.prop_element(sink.param);
        if let Some(prop) = labels
            .prop_label(sink.param)
            .or(prop_element.map(|(prop, _)| prop))
        {
            let Some(receiver) = receiver.filter(|r| {
                matches!(
                    unwrap_parens(r).kind,
                    ExprKind::Variable(_)
                        | ExprKind::New(_)
                        | ExprKind::MethodCall(_)
                        | ExprKind::NullsafeMethodCall(_)
                )
            }) else {
                continue;
            };
            let taint = match prop_element {
                Some((_, key)) => {
                    receiver_prop_key_taint(Some(receiver), prop, key, ctx, ea.db, &ea.file)
                }
                None => receiver_prop_taint(Some(receiver), prop, ctx, ea.db, &ea.file),
            };
            ea.taint_summary.record_param_sinks_via(
                taint,
                sink.kinds,
                &sink.issue,
                None,
                sink.via.clone(),
            );
            if taint.concrete().intersects(sink.kinds) && !emitted.contains(&sink.issue) {
                emitted.push(sink.issue.clone());
                ea.emit_receiver_taint_via(
                    sink.issue.clone(),
                    span,
                    receiver,
                    prop,
                    sink.kinds,
                    ctx,
                    sink.via.as_deref(),
                );
            }
            continue;
        }
        for value in labels.slot_args(sink.param, params, args, arg_types, ctx, ea.db, &ea.file) {
            if sink.issue == mir_issues::IssueKind::TaintedCommandArgument
                && !may_start_with_dash(value, ctx)
            {
                continue;
            }
            let taint = labels.slot_arg_taint(sink.param, value, ctx, ea.db, &ea.file);
            ea.taint_summary.record_param_sinks_via(
                taint,
                sink.kinds,
                &sink.issue,
                None,
                sink.via.clone(),
            );
            if taint.concrete().intersects(sink.kinds) && !emitted.contains(&sink.issue) {
                emitted.push(sink.issue.clone());
                ea.emit_taint_via(
                    sink.issue.clone(),
                    span,
                    value,
                    sink.kinds,
                    ctx,
                    sink.via.as_deref(),
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Sink classification
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SinkKind {
    Html,        // echo / print → XSS
    Sql,         // DB query functions → SQL injection
    Shell,       // system / exec / shell_exec → command injection
    File,        // filesystem path args → path traversal / local file inclusion
    Unserialize, // unserialize → PHP object injection
    Header,      // header → response splitting / open redirect
    Cookie,      // setcookie / setrawcookie → cookie injection
    Ssrf,        // connection targets → server-side request forgery
    Ldap,        // LDAP filters and DNs → LDAP injection
    Xpath,       // XPath expressions → XPath injection
    Callable,    // callbacks and dynamic calls → arbitrary code paths
    Xml,         // XML parsed with entity expansion → XXE / XML denial of service
    Eval,        // code that will run: PHP files written, templates compiled → code injection
    Csv,         // spreadsheet export fields → formula injection
    Log,         // log messages → forged log entries
    Regex,       // regex patterns → ReDoS / regex injection
    Env,         // process environment → APP_ENV switch / LD_PRELOAD
}

impl SinkKind {
    pub fn issue(self) -> mir_issues::IssueKind {
        use mir_issues::IssueKind;
        match self {
            SinkKind::Html => IssueKind::TaintedHtml,
            SinkKind::Sql => IssueKind::TaintedSql,
            SinkKind::Shell => IssueKind::TaintedShell,
            SinkKind::Header => IssueKind::TaintedHeader,
            SinkKind::Cookie => IssueKind::TaintedCookie,
            SinkKind::File => IssueKind::TaintedFile,
            SinkKind::Unserialize => IssueKind::TaintedUnserialize,
            SinkKind::Ssrf => IssueKind::TaintedSsrf,
            SinkKind::Ldap => IssueKind::TaintedLdap,
            SinkKind::Xpath => IssueKind::TaintedXpath,
            SinkKind::Callable => IssueKind::TaintedCallable,
            SinkKind::Xml => IssueKind::TaintedXml,
            SinkKind::Eval => IssueKind::TaintedEval,
            SinkKind::Csv => IssueKind::TaintedCsv,
            SinkKind::Log => IssueKind::TaintedLog,
            SinkKind::Regex => IssueKind::TaintedRegex,
            SinkKind::Env => IssueKind::TaintedEnvironment,
        }
    }

    pub fn taint(self) -> Taint {
        match self {
            SinkKind::Html => Taint::HTML,
            SinkKind::Sql => Taint::SQL_QUOTED,
            SinkKind::Shell => Taint::SHELL,
            SinkKind::File => Taint::FILE,
            SinkKind::Unserialize => Taint::UNSERIALIZE,
            SinkKind::Header => Taint::HEADER,
            SinkKind::Cookie => Taint::COOKIE,
            SinkKind::Ssrf => Taint::SSRF,
            SinkKind::Ldap => Taint::LDAP,
            SinkKind::Xpath => Taint::XPATH,
            SinkKind::Callable => Taint::CALLABLE,
            SinkKind::Xml => Taint::OTHER,
            SinkKind::Eval => Taint::EVAL,
            SinkKind::Regex => Taint::REGEX,
            SinkKind::Env => Taint::ENV,
            SinkKind::Csv => Taint::OTHER,
            // A line break is what forges an entry, as it splits a header.
            SinkKind::Log => Taint::HEADER,
        }
    }
}

/// One dangerous parameter of a builtin sink. `index: None` means every argument.
#[derive(Debug, Clone, Copy)]
pub struct SinkParam {
    pub index: Option<usize>,
    pub name: &'static str,
    pub kind: SinkKind,
}

pub(super) const fn any(kind: SinkKind) -> SinkParam {
    SinkParam {
        index: None,
        name: "",
        kind,
    }
}

pub(super) const fn at(index: usize, name: &'static str, kind: SinkKind) -> SinkParam {
    SinkParam {
        index: Some(index),
        name,
        kind,
    }
}

macro_rules! sinks {
    ($($param:expr),* $(,)?) => {{
        const PARAMS: &[SinkParam] = &[$($param),*];
        PARAMS
    }};
}

/// The parameters of builtin `fn_name` that are taint sinks.
pub fn builtin_sinks(fn_name: &str) -> &'static [SinkParam] {
    use SinkKind::*;
    match crate::util::php_ident_lowercase(fn_name.trim_start_matches('\\')).as_str() {
        "echo" | "print" | "printf" | "vprintf" | "fprintf" | "vfprintf" | "var_dump" => {
            sinks![any(Html)]
        }
        "print_r" | "var_export" | "highlight_string" => sinks![at(0, "value", Html)],

        "header" => sinks![at(0, "header", Header)],
        "error_log" => sinks![at(0, "message", Log)],
        "putenv" => sinks![at(0, "assignment", Env)],
        "ini_set" | "ini_alter" => sinks![at(0, "option", Env), at(1, "value", Env)],
        "set_include_path" => sinks![at(0, "include_path", File)],
        "preg_match" | "preg_match_all" | "preg_replace" | "preg_filter" | "preg_split"
        | "preg_grep" => sinks![at(0, "pattern", Regex)],
        "preg_replace_callback" => sinks![at(0, "pattern", Regex), at(1, "callback", Callable)],
        "setcookie" | "setrawcookie" => sinks![at(0, "name", Cookie), at(1, "value", Cookie)],
        "mail" | "mb_send_mail" => sinks![
            at(3, "additional_headers", Header),
            at(4, "additional_params", Shell),
        ],

        "mysql_query"
        | "mysqli_query"
        | "mysqli_real_query"
        | "mysqli_multi_query"
        | "mysql_unbuffered_query"
        | "mysql_db_query"
        | "mysqli_prepare"
        | "mysqli_stmt_prepare"
        | "pg_query"
        | "pg_send_query"
        | "pg_prepare"
        | "pg_exec"
        | "sqlite_query"
        | "sqlite_exec"
        | "sqlite_array_query"
        | "sqlite_single_query"
        | "sqlite_unbuffered_query"
        | "mssql_query"
        | "odbc_exec"
        | "odbc_prepare"
        | "oci_parse"
        | "db2_exec"
        | "db2_prepare" => sinks![any(Sql)],
        "mysqli_execute_query" => sinks![at(1, "query", Sql)],
        "sqlsrv_query" | "sqlsrv_prepare" => sinks![at(1, "sql", Sql)],

        "system" | "exec" | "shell_exec" | "passthru" | "popen" | "proc_open" | "expect_popen" => {
            sinks![at(0, "command", Shell)]
        }
        "pcntl_exec" => sinks![at(0, "path", Shell), at(1, "args", Shell)],
        "ssh2_exec" => sinks![at(1, "command", Shell)],

        "fopen"
        | "file_get_contents"
        | "file_put_contents"
        | "readfile"
        | "file"
        | "unlink"
        | "touch"
        | "chmod"
        | "chown"
        | "parse_ini_file"
        | "simplexml_load_file"
        | "highlight_file"
        | "show_source"
        | "php_strip_whitespace"
        | "getimagesize"
        | "gzopen"
        | "gzfile"
        | "readgzfile"
        | "chgrp"
        | "exif_read_data"
        | "exif_thumbnail"
        | "imagecreatefromavif"
        | "imagecreatefrombmp"
        | "imagecreatefromgd"
        | "imagecreatefromgd2"
        | "imagecreatefromgif"
        | "imagecreatefromjpeg"
        | "imagecreatefrompng"
        | "imagecreatefromtga"
        | "imagecreatefromwbmp"
        | "imagecreatefromwebp"
        | "imagecreatefromxbm"
        | "imagecreatefromxpm"
        | "bzopen"
        | "lchown"
        | "lchgrp" => sinks![at(0, "filename", File)],
        "tempnam" => sinks![at(0, "directory", File)],
        "finfo_file" => sinks![at(1, "filename", File)],
        // The file curl reads and uploads to wherever the request goes.
        "curl_file_create" => sinks![at(0, "filename", File)],
        "mkdir" | "rmdir" | "scandir" | "opendir" | "chdir" => sinks![at(0, "directory", File)],
        "copy" | "rename" => sinks![at(0, "from", File), at(1, "to", File)],
        "symlink" | "link" => sinks![at(0, "target", File), at(1, "link", File)],
        "readlink" => sinks![at(0, "path", File)],
        "glob" => sinks![at(0, "pattern", File)],
        "dl" => sinks![at(0, "extension_filename", File)],
        "move_uploaded_file" => sinks![at(1, "to", File)],

        "fsockopen" | "pfsockopen" => sinks![at(0, "hostname", Ssrf)],
        "get_headers" | "curl_init" => sinks![at(0, "url", Ssrf)],
        "stream_socket_client" => sinks![at(0, "address", Ssrf)],
        "ftp_connect" | "ftp_ssl_connect" | "ssh2_connect" | "ldap_connect" => {
            sinks![at(0, "hostname", Ssrf)]
        }
        "socket_connect" => sinks![at(1, "address", Ssrf)],

        "ldap_search" | "ldap_list" | "ldap_read" => {
            sinks![at(1, "base", Ldap), at(2, "filter", Ldap)]
        }
        "ldap_delete" | "ldap_compare" | "ldap_bind" | "ldap_add" | "ldap_modify"
        | "ldap_mod_add" | "ldap_mod_del" | "ldap_mod_replace" | "ldap_rename" => {
            sinks![at(1, "dn", Ldap)]
        }

        "unserialize" | "igbinary_unserialize" | "yaml_parse" | "session_decode" => {
            sinks![at(0, "data", Unserialize)]
        }

        "call_user_func"
        | "call_user_func_array"
        | "forward_static_call"
        | "forward_static_call_array"
        | "register_shutdown_function"
        | "register_tick_function"
        | "spl_autoload_register"
        | "set_error_handler"
        | "set_exception_handler"
        | "array_map"
        | "ob_start" => sinks![at(0, "callback", Callable)],
        "usort"
        | "uasort"
        | "uksort"
        | "array_filter"
        | "array_walk"
        | "array_walk_recursive"
        | "array_reduce"
        | "iterator_apply" => sinks![at(1, "callback", Callable)],

        _ => sinks![],
    }
}

/// The first sink kind of builtin `fn_name`, if it is a sink.
pub fn classify_sink(fn_name: &str) -> Option<SinkKind> {
    builtin_sinks(fn_name).first().map(|p| p.kind)
}

/// Functions whose arguments [`option_sink_values`] may report: sinks for some arguments only.
pub fn has_option_sinks(fn_lower: &str) -> bool {
    trailing_callback(fn_lower)
        || matches!(
            fn_lower,
            "curl_setopt"
                | "curl_setopt_array"
                | "preg_replace_callback_array"
                | "fwrite"
                | "fputs"
                | "simplexml_load_string"
                | "fputcsv"
                | "file_put_contents"
        )
}

/// Builtins taking their callback after a variable number of arrays: `array_udiff($a, $b, $cb)`.
fn trailing_callback(fn_lower: &str) -> bool {
    matches!(
        fn_lower,
        "array_udiff"
            | "array_udiff_assoc"
            | "array_udiff_uassoc"
            | "array_uintersect"
            | "array_uintersect_assoc"
            | "array_uintersect_uassoc"
            | "array_diff_ukey"
            | "array_diff_uassoc"
            | "array_intersect_ukey"
            | "array_intersect_uassoc"
    )
}

/// Methods whose arguments [`method_sink_value`] may report, whatever the arguments.
pub fn may_be_method_sink(db: &dyn crate::db::MirDatabase, fqcn: &str, method_lower: &str) -> bool {
    let is_a = |base: &str| {
        fqcn.eq_ignore_ascii_case(base) || crate::db::extends_or_implements(db, fqcn, base)
    };
    match method_lower {
        "fputcsv" => is_a("SplFileObject"),
        "emergency" | "alert" | "critical" | "error" | "warning" | "notice" | "info" | "debug"
        | "log" => is_a("Psr\\Log\\LoggerInterface"),
        "loadxml" => is_a("DOMDocument"),
        "xml" => is_a("XMLReader"),
        "load" | "loadhtmlfile" => is_a("DOMDocument"),
        "open" => is_a("XMLReader") || is_a("ZipArchive"),
        "extractto" | "addfile" => is_a("ZipArchive"),
        "createtemplate" => is_a("Twig\\Environment") || is_a("Smarty") || is_a("Smarty\\Smarty"),
        "fetch" | "display" => is_a("Smarty") || is_a("Smarty\\Smarty"),
        "redirect" | "file" => {
            is_a("Symfony\\Bundle\\FrameworkBundle\\Controller\\AbstractController")
                || method_lower == "file" && is_a(LARAVEL_RESPONSE_FACTORY)
        }
        "setcontent" => is_a("Symfony\\Component\\HttpFoundation\\Response"),
        "make" | "download" => is_a(LARAVEL_RESPONSE_FACTORY),
        "to" | "away" => is_a("Illuminate\\Routing\\Redirector"),
        _ => {
            crate::security::http_client_url_param(db, fqcn, method_lower).is_some()
                || upload_destination_args(db, fqcn, method_lower) > 0
        }
    }
}

/// How many leading arguments of an uploaded file method name where it is saved: the directory
/// and file name of `$file->move($dir, $name)` and Laravel's `storeAs($path, $name)`. A client's
/// file name or extension there can climb out of the directory or save a script.
fn upload_destination_args(
    db: &dyn crate::db::MirDatabase,
    fqcn: &str,
    method_lower: &str,
) -> usize {
    let is_a = |base: &str| {
        fqcn.eq_ignore_ascii_case(base) || crate::db::extends_or_implements(db, fqcn, base)
    };
    match method_lower {
        "move" if is_a("Symfony\\Component\\HttpFoundation\\File\\File") => 2,
        "storeas" | "storepubliclyas" if is_a("Illuminate\\Http\\UploadedFile") => 2,
        _ => 0,
    }
}

/// Values reaching sinks that depend on another argument: `curl_setopt($ch,
/// CURLOPT_URL, $url)`, `curl_setopt_array($ch, [CURLOPT_URL => $url])`.
pub fn option_sink_values<'e>(
    fn_name_lower: &str,
    args: &'e [php_ast::owned::Arg],
    values: &crate::security_value::Values,
) -> Vec<(&'e Expr, SinkKind)> {
    let option_kind = |e: &Expr| match e.kind.name_bare() {
        Some("CURLOPT_URL" | "CURLOPT_PROXY") => Some(SinkKind::Ssrf),
        Some("CURLOPT_HTTPHEADER") => Some(SinkKind::Header),
        _ => None,
    };
    let fn_name_lower = fn_name_lower.trim_start_matches('\\');
    if trailing_callback(fn_name_lower) {
        let positional = args.iter().take_while(|a| a.name.is_none() && !a.unpack());
        return positional
            .last()
            .filter(|_| args.iter().all(|a| a.name.is_none() && !a.unpack()))
            .and_then(|a| a.value())
            .map(|v| (v, SinkKind::Callable))
            .into_iter()
            .collect();
    }
    match fn_name_lower {
        "fwrite" | "fputs" => match (
            crate::taint_guard::positional_arg(args, 0).map(|h| &unwrap_parens(h).kind),
            crate::taint_guard::positional_arg(args, 1),
        ) {
            (Some(ExprKind::Variable(handle)), Some(data))
                if values
                    .ctx
                    .has_value_origin(handle, ValueOrigin::OutputStream) =>
            {
                vec![(data, SinkKind::Html)]
            }
            _ => Vec::new(),
        },
        "preg_replace_callback_array" => {
            match args.first().and_then(|a| a.value()).map(|v| &v.kind) {
                Some(ExprKind::Array(elements)) => elements
                    .iter()
                    .flat_map(|el| {
                        let pattern = el.key.as_ref().map(|k| (k, SinkKind::Regex));
                        pattern
                            .into_iter()
                            .chain([(el.value(), SinkKind::Callable)])
                    })
                    .collect(),
                Some(_) => args
                    .first()
                    .and_then(|a| a.value())
                    .map(|v| vec![(v, SinkKind::Callable)])
                    .unwrap_or_default(),
                None => Vec::new(),
            }
        }
        "curl_setopt" => match (args.get(1).and_then(|a| a.value()), args.get(2)) {
            (Some(option), Some(value)) => option_kind(option)
                .and_then(|kind| value.value().map(|v| (v, kind)))
                .into_iter()
                .collect(),
            _ => Vec::new(),
        },
        "curl_setopt_array" => match args.get(1).and_then(|a| a.value()).map(|v| &v.kind) {
            Some(ExprKind::Array(elements)) => elements
                .iter()
                .filter_map(|el| Some((el.value(), option_kind(el.key.as_ref()?)?)))
                .collect(),
            _ => Vec::new(),
        },
        "simplexml_load_string" => xml_with_unsafe_flags(args, 0, "data", 2, "options", values)
            .map(|v| (v, SinkKind::Xml))
            .into_iter()
            .collect(),
        "fputcsv" => args
            .get(1)
            .filter(|a| a.name.is_none() && !a.unpack())
            .and_then(|a| a.value())
            .map(csv_formula_fields)
            .unwrap_or_default(),
        "file_put_contents" => match (
            args.first()
                .filter(|a| a.name.is_none())
                .and_then(|a| a.value()),
            args.get(1)
                .filter(|a| a.name.is_none())
                .and_then(|a| a.value()),
        ) {
            (Some(path), Some(data)) if has_php_extension(path) => vec![(data, SinkKind::Eval)],
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// Laravel's global helpers whose first argument becomes the response: `response($content)` and
/// `redirect($to)`.
pub fn framework_function_sinks(db: &dyn crate::db::MirDatabase, fn_name_lower: &str) -> bool {
    matches!(fn_name_lower, "response" | "redirect") && crate::frameworks::laravel::active(db)
}

/// Values reaching the sinks of [`framework_function_sinks`]: content built from request data,
/// and a redirect whose start the client chooses.
pub fn framework_function_sink_values<'e>(
    db: &dyn crate::db::MirDatabase,
    fn_name_lower: &str,
    args: &'e [php_ast::owned::Arg],
    values: &crate::security_value::Values,
) -> Option<(&'e Expr, SinkKind)> {
    if !framework_function_sinks(db, fn_name_lower) {
        return None;
    }
    let first = args
        .first()
        .filter(|a| a.name.is_none() && !a.unpack())?
        .value()?;
    match fn_name_lower {
        "response" if contains_request_value(first, values) => Some((first, SinkKind::Html)),
        "redirect" if starts_with_request_value(first, values) => Some((first, SinkKind::Header)),
        _ => None,
    }
}

/// A path whose literal end names a PHP script: `$dir . '/config.php'`, `"cache/$key.phtml"`.
fn has_php_extension(path: &Expr) -> bool {
    let mut last = unwrap_parens(path);
    while let ExprKind::Binary(b) = &last.kind {
        if b.op != php_ast::ast::BinaryOp::Concat {
            break;
        }
        last = unwrap_parens(&b.right);
    }
    let text = match &last.kind {
        ExprKind::String(s) => s.as_str(),
        ExprKind::InterpolatedString(parts) => match parts.last() {
            Some(StringPart::Literal(s)) => s.as_str(),
            _ => return false,
        },
        _ => return false,
    };
    let text = text.to_ascii_lowercase();
    [".php", ".phtml", ".phar", ".pht"]
        .iter()
        .any(|ext| text.ends_with(ext))
}

/// The XML argument of a parse call whose libxml flags load external entities or
/// DTDs, or lift the size limits.
fn xml_with_unsafe_flags<'e>(
    args: &'e [php_ast::owned::Arg],
    xml_index: usize,
    xml_name: &str,
    flags_index: usize,
    flags_name: &str,
    values: &crate::security_value::Values,
) -> Option<&'e Expr> {
    const NOENT_DTDLOAD_PARSEHUGE: i64 = 2 | 4 | 524_288;
    let arg = |index: usize, name: &str| {
        args.iter()
            .find(|a| a.name.as_ref().is_some_and(|n| n.last_part() == name))
            .or_else(|| args.get(index).filter(|a| a.name.is_none()))
            .and_then(|a| a.value())
    };
    let flags = arg(flags_index, flags_name)?;
    let unsafe_flags = ["LIBXML_NOENT", "LIBXML_DTDLOAD", "LIBXML_PARSEHUGE"]
        .iter()
        .any(|flag| has_flag(flags, flag))
        || values
            .of(flags)
            .and_then(|v| v.as_int())
            .is_some_and(|bits| bits & NOENT_DTDLOAD_PARSEHUGE != 0);
    unsafe_flags.then(|| arg(xml_index, xml_name)).flatten()
}

/// The value a method call sinks when only some calls are sinks: XML that `DOMDocument::loadXML()`
/// or `XMLReader::XML()` parses with unsafe flags, template source that Twig's
/// `createTemplate()` or a Smarty `string:`/`eval:` resource compiles into code, or the URL an HTTP
/// client fetches.
pub fn method_sink_value<'e>(
    db: &dyn crate::db::MirDatabase,
    fqcn: &str,
    method_lower: &str,
    receiver: &Expr,
    args: &'e [php_ast::owned::Arg],
    values: &crate::security_value::Values,
) -> Vec<(&'e Expr, SinkKind)> {
    let is_a = |base: &str| {
        fqcn.eq_ignore_ascii_case(base) || crate::db::extends_or_implements(db, fqcn, base)
    };
    let first = || {
        args.first()
            .filter(|a| a.name.is_none())
            .and_then(|a| a.value())
    };
    if method_lower == "fputcsv" && is_a("SplFileObject") {
        return first().map(csv_formula_fields).unwrap_or_default();
    }
    if let Some(url) = crate::security::client_request_url(db, fqcn, method_lower, args) {
        return vec![(url, SinkKind::Ssrf)];
    }
    let destination = upload_destination_args(db, fqcn, method_lower);
    if destination > 0 {
        return args
            .iter()
            .take(destination)
            .filter(|a| a.name.is_none() && !a.unpack())
            .filter_map(|a| a.value())
            .map(|v| (v, SinkKind::File))
            .collect();
    }
    if is_a("Psr\\Log\\LoggerInterface") {
        let message = match method_lower {
            "emergency" | "alert" | "critical" | "error" | "warning" | "notice" | "info"
            | "debug" => first(),
            "log" => args
                .get(1)
                .filter(|a| a.name.is_none())
                .and_then(|a| a.value()),
            _ => None,
        };
        return message.map(|m| (m, SinkKind::Log)).into_iter().collect();
    }
    let value = match method_lower {
        "loadxml" if is_a("DOMDocument") => {
            let entities = matches!(&unwrap_parens(receiver).kind, ExprKind::Variable(v)
                if values.ctx.has_value_origin(v, ValueOrigin::ExternalEntities));
            if entities {
                first().map(|v| (v, SinkKind::Xml))
            } else {
                xml_with_unsafe_flags(args, 0, "source", 1, "options", values)
                    .map(|v| (v, SinkKind::Xml))
            }
        }
        "xml" if is_a("XMLReader") => {
            xml_with_unsafe_flags(args, 0, "source", 2, "flags", values).map(|v| (v, SinkKind::Xml))
        }
        "load" | "loadhtmlfile" if is_a("DOMDocument") => first().map(|v| (v, SinkKind::File)),
        "open" if is_a("XMLReader") || is_a("ZipArchive") => first().map(|v| (v, SinkKind::File)),
        "extractto" | "addfile" if is_a("ZipArchive") => first().map(|v| (v, SinkKind::File)),
        "createtemplate" if is_a("Twig\\Environment") => first().map(|v| (v, SinkKind::Eval)),
        "redirect" if is_a("Symfony\\Bundle\\FrameworkBundle\\Controller\\AbstractController") => {
            first()
                .filter(|url| starts_with_request_value(url, values))
                .map(|v| (v, SinkKind::Header))
        }
        "file" if is_a("Symfony\\Bundle\\FrameworkBundle\\Controller\\AbstractController") => {
            first().map(|v| (v, SinkKind::File))
        }
        "setcontent"
            if is_a("Symfony\\Component\\HttpFoundation\\Response")
                && !is_a("Symfony\\Component\\HttpFoundation\\JsonResponse") =>
        {
            first()
                .filter(|content| contains_request_value(content, values))
                .map(|v| (v, SinkKind::Html))
        }
        "make" if is_a(LARAVEL_RESPONSE_FACTORY) => first()
            .filter(|content| contains_request_value(content, values))
            .map(|v| (v, SinkKind::Html)),
        "download" | "file" if is_a(LARAVEL_RESPONSE_FACTORY) => {
            first().map(|v| (v, SinkKind::File))
        }
        "to" | "away" if is_a("Illuminate\\Routing\\Redirector") => first()
            .filter(|url| starts_with_request_value(url, values))
            .map(|v| (v, SinkKind::Header)),
        "fetch" | "display" | "createtemplate" if is_a("Smarty") || is_a("Smarty\\Smarty") => {
            first()
                .filter(|v| names_string_resource(v))
                .map(|v| (v, SinkKind::Eval))
        }
        _ => None,
    };
    value.into_iter().collect()
}

/// The first argument of a static call that runs it: template source `Blade::render($template)`
/// compiles, a command `Process::fromShellCommandline($command)` hands to a shell, a statement
/// `DB::select($sql)` runs, a URL `Http::get($url)` fetches, or HTML `Markup::create($html)` marks
/// safe to print.
pub fn static_method_sink_value<'e>(
    db: &dyn crate::db::MirDatabase,
    fqcn: &str,
    method_lower: &str,
    args: &'e [php_ast::owned::Arg],
) -> Option<(&'e Expr, SinkKind)> {
    let kind = static_method_sink_kind(db, fqcn, method_lower)?;
    args.first()
        .filter(|a| a.name.is_none())
        .and_then(|a| a.value())
        .map(|v| (v, kind))
}

/// The sink a static call's first argument reaches, whatever the argument.
pub fn static_method_sink_kind(
    db: &dyn crate::db::MirDatabase,
    fqcn: &str,
    method_lower: &str,
) -> Option<SinkKind> {
    let is_a = |base: &str| {
        fqcn.eq_ignore_ascii_case(base) || crate::db::extends_or_implements(db, fqcn, base)
    };
    match method_lower {
        "render"
            if fqcn.eq_ignore_ascii_case("Illuminate\\Support\\Facades\\Blade")
                || is_a("Illuminate\\View\\Compilers\\BladeCompiler") =>
        {
            Some(SinkKind::Eval)
        }
        "fromshellcommandline" if is_a("Symfony\\Component\\Process\\Process") => {
            Some(SinkKind::Shell)
        }
        "fromcallable" if fqcn.eq_ignore_ascii_case("Closure") => Some(SinkKind::Callable),
        _ if fqcn.eq_ignore_ascii_case("Illuminate\\Support\\Facades\\DB")
            && LARAVEL_CONNECTION_SQL.contains(&method_lower) =>
        {
            Some(SinkKind::Sql)
        }
        // Models forward static calls to a fresh query builder: `User::whereRaw($sql)`.
        _ if LARAVEL_BUILDER_RAW.contains(&method_lower)
            && is_a("Illuminate\\Database\\Eloquent\\Model") =>
        {
            Some(SinkKind::Sql)
        }
        "get" | "post" | "put" | "patch" | "delete" | "head"
            if fqcn.eq_ignore_ascii_case("Illuminate\\Support\\Facades\\Http") =>
        {
            Some(SinkKind::Ssrf)
        }
        "to" | "away" if fqcn.eq_ignore_ascii_case("Illuminate\\Support\\Facades\\Redirect") => {
            Some(SinkKind::Header)
        }
        "make" if fqcn.eq_ignore_ascii_case("Illuminate\\Support\\Facades\\Response") => {
            Some(SinkKind::Html)
        }
        "download" | "file"
            if fqcn.eq_ignore_ascii_case("Illuminate\\Support\\Facades\\Response") =>
        {
            Some(SinkKind::File)
        }
        // Drupal renders markup objects without escaping.
        "create" if is_a("Drupal\\Component\\Render\\MarkupInterface") => Some(SinkKind::Html),
        _ => None,
    }
}

/// A Smarty resource that compiles the rest of the string as a template: `'string:' . $tpl`.
fn names_string_resource(resource: &Expr) -> bool {
    let mut first = unwrap_parens(resource);
    while let ExprKind::Binary(b) = &first.kind {
        if b.op != php_ast::ast::BinaryOp::Concat {
            break;
        }
        first = unwrap_parens(&b.left);
    }
    let text = match &first.kind {
        ExprKind::String(s) => s.as_str(),
        ExprKind::InterpolatedString(parts) => match parts.first() {
            Some(StringPart::Literal(s)) => s.as_str(),
            _ => return false,
        },
        _ => return false,
    };
    let text = text.to_ascii_lowercase();
    text.starts_with("string:") || text.starts_with("eval:")
}

/// `proc_open([...])` runs the program directly, so its arguments can't inject shell syntax.
pub fn proc_open_bypasses_shell(args: &[php_ast::owned::Arg], ctx: &FlowState) -> bool {
    let Some(command) = args.first().and_then(|a| a.value()) else {
        return false;
    };
    match &command.kind {
        ExprKind::Array(_) => true,
        ExprKind::Variable(name) => {
            let ty = ctx.get_var(name.trim_start_matches('$'));
            !ty.types.is_empty() && ty.types.iter().all(|a| a.is_array())
        }
        _ => false,
    }
}

/// `unserialize($data, ['allowed_classes' => false])`, or a literal class list, can't reach a gadget.
pub fn unserialize_disallows_classes(args: &[php_ast::owned::Arg], ctx: &FlowState) -> bool {
    use mir_types::atomic::ArrayKey;
    use mir_types::Atomic;
    let Some(options) = args.get(1).and_then(|a| a.value()) else {
        return false;
    };
    match &options.kind {
        ExprKind::Array(options) => options.iter().any(|el| {
            matches!(el.key.as_ref().map(|k| &k.kind), Some(ExprKind::String(k)) if k.as_str() == "allowed_classes")
                && match &el.value().kind {
                    ExprKind::Bool(false) => true,
                    ExprKind::Array(classes) => classes.iter().all(|class| {
                        matches!(
                            class.value().kind,
                            ExprKind::String(_) | ExprKind::ClassConstAccess(_)
                        )
                    }),
                    _ => false,
                }
        }),
        ExprKind::Variable(name) => matches!(
            ctx.get_var(name).types.as_slice(),
            [Atomic::TKeyedArray { properties, .. }]
                if properties.iter().any(|(key, prop)| {
                    matches!(key, ArrayKey::String(k) if k.as_ref() == "allowed_classes")
                        && matches!(
                            prop.ty.types.as_slice(),
                            [Atomic::TFalse] | [Atomic::TKeyedArray { is_open: false, .. }]
                        )
                })
        ),
        _ => false,
    }
}

/// What assigning `value` to a `DOMDocument` property does to external entities: `Some(true)`
/// for `$doc->validateOnParse = true` and the other properties that make `loadXML()` load
/// external DTDs or substitute entities, as `LIBXML_DTDLOAD` and `LIBXML_NOENT` do.
pub fn external_entities_setting(prop: &str, value: &Expr) -> Option<bool> {
    if !matches!(
        prop,
        "validateOnParse" | "resolveExternals" | "substituteEntities"
    ) {
        return None;
    }
    Some(match &unwrap_parens(value).kind {
        ExprKind::Bool(b) => *b,
        ExprKind::Int(i) => *i != 0,
        _ => false,
    })
}

/// Whether a printing call stays out of the response: `fprintf(STDERR, ...)` writes to the error
/// stream, as `fprintf($h, ...)` does to a file `$h = fopen('log.txt', 'a')` opened, and
/// `print_r($x, $flag)` may hand its output back unless the flag is literally false.
pub fn output_stays_out_of_response(
    fn_name_lower: &str,
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
) -> bool {
    let arg_kind = |index: usize| args.get(index).and_then(|a| a.value()).map(|v| &v.kind);
    match fn_name_lower {
        "fprintf" | "vfprintf" => match arg_kind(0) {
            Some(ExprKind::Variable(handle)) => {
                ctx.has_value_origin(handle, ValueOrigin::FileHandle)
            }
            Some(handle) => handle.name_bare() == Some("STDERR"),
            None => false,
        },
        "print_r" | "var_export" | "highlight_string" => {
            !matches!(arg_kind(1), None | Some(ExprKind::Bool(false)))
        }
        _ => false,
    }
}

/// Database classes of PHP frameworks, with the methods taking an SQL statement first.
const FRAMEWORK_SQL_METHODS: &[(&str, &[&str])] = &[
    (
        "Doctrine\\DBAL\\Connection",
        &[
            "query",
            "exec",
            "prepare",
            "executequery",
            "executestatement",
            "executeupdate",
            "fetchone",
            "fetchassociative",
            "fetchnumeric",
            "fetchallassociative",
            "fetchallnumeric",
            "fetchallkeyvalue",
            "fetchallassociativeindexed",
            "fetchfirstcolumn",
            "iterateassociative",
            "iteratenumeric",
            "iteratecolumn",
        ],
    ),
    (
        "Illuminate\\Database\\ConnectionInterface",
        LARAVEL_CONNECTION_SQL,
    ),
    ("Illuminate\\Database\\Query\\Builder", LARAVEL_BUILDER_RAW),
    (
        "Illuminate\\Database\\Eloquent\\Builder",
        LARAVEL_BUILDER_RAW,
    ),
    (
        "Illuminate\\Database\\Eloquent\\Relations\\Relation",
        LARAVEL_BUILDER_RAW,
    ),
    (
        "Doctrine\\ORM\\EntityManagerInterface",
        &["createquery", "createnativequery"],
    ),
    ("Doctrine\\ORM\\Query", &["setdql"]),
    ("Doctrine\\ORM\\QueryBuilder", DOCTRINE_BUILDER_CLAUSES),
    (
        "Doctrine\\DBAL\\Query\\QueryBuilder",
        DOCTRINE_BUILDER_CLAUSES,
    ),
    ("yii\\db\\Connection", &["createcommand"]),
    ("yii\\db\\Command", &["setsql", "setrawsql"]),
    (
        "CodeIgniter\\Database\\BaseConnection",
        &["query", "simplequery"],
    ),
    ("CI_DB_driver", &["query", "simple_query"]),
    ("Cake\\Database\\Connection", &["query", "execute"]),
    (
        "Laminas\\Db\\Adapter\\Adapter",
        &["query", "createstatement"],
    ),
    ("Joomla\\Database\\DatabaseDriver", &["setquery"]),
    ("JDatabaseDriver", &["setquery"]),
];

/// Laravel's `response()` factory, whose `make()` content is the response body.
const LARAVEL_RESPONSE_FACTORY: &str = "Illuminate\\Contracts\\Routing\\ResponseFactory";

/// Laravel connection methods taking a raw statement first, also reached as `DB::select()`.
const LARAVEL_CONNECTION_SQL: &[&str] = &[
    "select",
    "selectone",
    "selectfromwriteconnection",
    "selectresultsets",
    "scalar",
    "cursor",
    "statement",
    "affectingstatement",
    "unprepared",
    "insert",
    "update",
    "delete",
    "raw",
];

/// Laravel query builder clauses taking raw SQL first: `$query->whereRaw($sql, $bindings)`.
const LARAVEL_BUILDER_RAW: &[&str] = &[
    "selectraw",
    "fromraw",
    "whereraw",
    "orwhereraw",
    "havingraw",
    "orhavingraw",
    "orderbyraw",
    "groupbyraw",
];

/// Doctrine query builder clauses whose expression text is copied into the DQL or SQL unchanged:
/// `$qb->where('u.name = ' . $name)`.
const DOCTRINE_BUILDER_CLAUSES: &[&str] = &[
    "select",
    "addselect",
    "where",
    "andwhere",
    "orwhere",
    "having",
    "andhaving",
    "orhaving",
    "groupby",
    "addgroupby",
    "orderby",
    "addorderby",
];

/// A Joomla query builder clause, whose SQL text starts outside quotes: `$query->order($sql)`.
pub fn is_joomla_query_clause(
    db: &dyn crate::db::MirDatabase,
    fqcn: &str,
    method_lower: &str,
) -> bool {
    JOOMLA_QUERY_CLAUSES.contains(&method_lower)
        && JOOMLA_QUERY_CLASSES.iter().any(|class| {
            fqcn.eq_ignore_ascii_case(class) || crate::db::extends_or_implements(db, fqcn, class)
        })
}

const JOOMLA_QUERY_CLASSES: &[&str] = &[
    "Joomla\\Database\\DatabaseQuery",
    "Joomla\\Database\\QueryInterface",
    "JDatabaseQuery",
];

/// Joomla query builder clauses taking raw SQL first. `join()` takes its type first.
const JOOMLA_QUERY_CLAUSES: &[&str] = &[
    "select",
    "from",
    "where",
    "order",
    "group",
    "having",
    "set",
    "columns",
    "values",
    "innerjoin",
    "leftjoin",
    "rightjoin",
    "outerjoin",
];

/// The sink kind of a method call on a database or XPath class, matching subclasses too: a
/// custom `Database extends PDO` is as much a sink.
pub fn classify_method_sink(
    db: &dyn crate::db::MirDatabase,
    fqcn: &str,
    method_name: &str,
) -> Option<SinkKind> {
    let method = crate::util::php_ident_lowercase(method_name);
    let method = method.as_str();
    let framework_method = FRAMEWORK_SQL_METHODS
        .iter()
        .any(|(_, methods)| methods.contains(&method));
    if !framework_method
        && !JOOMLA_QUERY_CLAUSES.contains(&method)
        && !matches!(
            method,
            "query"
                | "exec"
                | "prepare"
                | "real_query"
                | "multi_query"
                | "evaluate"
                | "xpath"
                | "execute_query"
                | "querysingle"
                | "get_var"
                | "get_row"
                | "get_col"
                | "get_results"
                | "insert"
                | "replace"
                | "update"
                | "delete"
                | "_insert_replace_helper"
        )
    {
        return None;
    }
    let is_a = |base: &str| {
        fqcn.eq_ignore_ascii_case(base) || crate::db::extends_or_implements(db, fqcn, base)
    };

    if is_a("PDO") && matches!(method, "query" | "exec" | "prepare") {
        return Some(SinkKind::Sql);
    }
    // WordPress: `prepare()` escapes its placeholder values, not the statement around them, and
    // the write helpers take the table first.
    if crate::frameworks::wordpress::is_sql_statement_method(db, fqcn, method) {
        return Some(SinkKind::Sql);
    }
    if is_a("mysqli")
        && matches!(
            method,
            "query" | "prepare" | "real_query" | "multi_query" | "execute_query"
        )
    {
        return Some(SinkKind::Sql);
    }
    if is_a("mysqli_stmt") && method == "prepare" {
        return Some(SinkKind::Sql);
    }
    if is_a("SQLite3") && matches!(method, "query" | "exec" | "prepare" | "querysingle") {
        return Some(SinkKind::Sql);
    }
    let framework_sql = FRAMEWORK_SQL_METHODS
        .iter()
        .any(|(class, methods)| methods.contains(&method) && is_a(class))
        || is_joomla_query_clause(db, fqcn, method);
    if framework_sql {
        return Some(SinkKind::Sql);
    }
    if is_a("DOMXPath") && matches!(method, "query" | "evaluate") {
        return Some(SinkKind::Xpath);
    }
    if is_a("SimpleXMLElement") && method == "xpath" {
        return Some(SinkKind::Xpath);
    }
    None
}

/// Constructors whose first argument is a sink: `new SplFileObject($path)`.
/// Only the stub constructor counts: a subclass overriding `__construct`, or
/// `SplTempFileObject` (first argument isn't a path), takes other arguments.
pub fn classify_constructor_sink(
    db: &dyn crate::db::MirDatabase,
    fqcn: &str,
    args: &[php_ast::owned::Arg],
    values: &crate::security_value::Values,
) -> Option<SinkKind> {
    match constructor_declarer(db, fqcn)?.as_str() {
        "simplexmlelement" if loads_url(args, values) => Some(SinkKind::Ssrf),
        "simplexmlelement" => {
            xml_with_unsafe_flags(args, 0, "data", 1, "options", values).map(|_| SinkKind::Xml)
        }
        "phar" | "phardata" => Some(SinkKind::File),
        "splfileobject"
        | "directoryiterator"
        | "filesystemiterator"
        | "recursivedirectoryiterator"
        | "globiterator"
        | "curlfile" => Some(SinkKind::File),
        "soapclient" => Some(SinkKind::Ssrf),
        "symfony\\component\\httpfoundation\\binaryfileresponse" => Some(SinkKind::File),
        // Templates print these wrappers without escaping; libraries wrap their own filtered HTML.
        "twig\\markup" | "illuminate\\support\\htmlstring"
            if first_arg(args).is_some_and(|html| contains_request_value(html, values)) =>
        {
            Some(SinkKind::Html)
        }
        // Drupal's secured redirects reject targets off the site.
        "symfony\\component\\httpfoundation\\redirectresponse"
            if first_arg(args).is_some_and(|url| starts_with_request_value(url, values))
                && !crate::db::extends_or_implements(
                    db,
                    fqcn,
                    "Drupal\\Component\\HttpFoundation\\SecuredRedirectResponse",
                ) =>
        {
            Some(SinkKind::Header)
        }
        "symfony\\component\\httpfoundation\\response" | "illuminate\\http\\response"
            if first_arg(args).is_some_and(|content| contains_request_value(content, values))
                && !declares_non_html_type(args, values) =>
        {
            Some(SinkKind::Html)
        }
        _ => None,
    }
}

/// The lowercased class declaring the constructor `new $fqcn` runs.
fn constructor_declarer(db: &dyn crate::db::MirDatabase, fqcn: &str) -> Option<String> {
    let (declarer, _) =
        crate::db::find_method_in_chain(db, crate::db::Fqcn::from_str(db, fqcn), "__construct")?;
    Some(crate::util::php_ident_lowercase(declarer.as_ref()))
}

/// Classes whose constructor [`classify_constructor_sink`] may report, whatever the arguments.
pub fn may_be_constructor_sink(db: &dyn crate::db::MirDatabase, fqcn: &str) -> bool {
    constructor_declarer(db, fqcn).is_some_and(|declarer| {
        matches!(
            declarer.as_str(),
            "simplexmlelement"
                | "phar"
                | "phardata"
                | "splfileobject"
                | "directoryiterator"
                | "filesystemiterator"
                | "recursivedirectoryiterator"
                | "globiterator"
                | "curlfile"
                | "soapclient"
                | "twig\\markup"
                | "illuminate\\support\\htmlstring"
                | "symfony\\component\\httpfoundation\\redirectresponse"
                | "symfony\\component\\httpfoundation\\response"
                | "symfony\\component\\httpfoundation\\binaryfileresponse"
                | "illuminate\\http\\response"
        )
    })
}

/// `new SimpleXMLElement($url, 0, true)`: the first argument names a document to fetch.
fn loads_url(args: &[php_ast::owned::Arg], values: &crate::security_value::Values) -> bool {
    let data_is_url = args.iter().enumerate().find_map(|(i, a)| match &a.name {
        Some(name) => (crate::parser::name_to_string_owned(name) == "dataIsURL").then_some(a),
        None => (i == 2).then_some(a),
    });
    data_is_url
        .and_then(|a| a.value())
        .and_then(|v| values.of(v))
        .is_some_and(|v| {
            matches!(v, crate::security_value::Value::Bool(true))
                || v.as_int().is_some_and(|i| i != 0)
        })
}

fn first_arg(args: &[php_ast::owned::Arg]) -> Option<&Expr> {
    args.first().filter(|a| !a.unpack()).and_then(|a| a.value())
}

fn is_request_value(expr: &Expr, values: &crate::security_value::Values) -> bool {
    crate::security::is_request_input(expr, values.ctx, values.db)
        || crate::security::reads_framework_request(expr, values.ctx, values.db, values.file)
}

/// A URL whose start, and so its scheme and host, is request data: `$request->get('next')`,
/// `$_GET['to'] . '?a=1'`. Generated URLs and paths with a literal start aren't.
pub(crate) fn starts_with_request_value(
    expr: &Expr,
    values: &crate::security_value::Values,
) -> bool {
    let mut first = unwrap_parens(expr);
    loop {
        first = match &first.kind {
            ExprKind::Binary(b) if b.op == php_ast::ast::BinaryOp::Concat => unwrap_parens(&b.left),
            ExprKind::InterpolatedString(parts) => match parts.first() {
                Some(StringPart::Expr(e)) => unwrap_parens(e),
                _ => return false,
            },
            _ => break,
        };
    }
    !names_script_path(first) && is_request_value(first, values)
}

/// `$request->getBasePath()` and the other reads of the script's own location, which the client
/// can't move off the site.
fn names_script_path(expr: &Expr) -> bool {
    matches!(&expr.kind, ExprKind::MethodCall(mc)
        if matches!(&mc.method.kind, ExprKind::Identifier(m)
            if ["getBasePath", "getBaseUrl", "getScriptName"].iter().any(|n| m.as_str().eq_ignore_ascii_case(n))))
}

/// Text built from request data: the value itself, or a part of a concatenation, an
/// interpolated string or `sprintf()` arguments.
pub(crate) fn contains_request_value(expr: &Expr, values: &crate::security_value::Values) -> bool {
    let expr = unwrap_parens(expr);
    match &expr.kind {
        ExprKind::Binary(b) if b.op == php_ast::ast::BinaryOp::Concat => {
            contains_request_value(&b.left, values) || contains_request_value(&b.right, values)
        }
        ExprKind::InterpolatedString(parts) => parts.iter().any(|part| match part {
            StringPart::Expr(e) => contains_request_value(e, values),
            _ => false,
        }),
        ExprKind::FunctionCall(fc)
            if fc
                .name
                .kind
                .name_bare()
                .is_some_and(|n| n.trim_start_matches('\\').eq_ignore_ascii_case("sprintf")) =>
        {
            fc.args
                .iter()
                .filter_map(|a| a.value())
                .any(|v| contains_request_value(v, values))
        }
        _ => is_request_value(expr, values),
    }
}

/// A `new Response($content, $status, $headers)` whose literal headers give a `Content-Type`
/// HTML can't run in: `['Content-Type' => 'application/json']`.
fn declares_non_html_type(
    args: &[php_ast::owned::Arg],
    values: &crate::security_value::Values,
) -> bool {
    let headers = args
        .iter()
        .enumerate()
        .find(|(i, a)| match &a.name {
            Some(name) => crate::parser::name_to_string_owned(name) == "headers",
            None => *i == 2,
        })
        .and_then(|(_, a)| a.value());
    let Some(headers) = headers.and_then(|h| values.of(h)) else {
        return false;
    };
    headers.entries().iter().any(|(key, value)| {
        key.as_ref()
            .and_then(|k| k.as_str())
            .is_some_and(|k| k.eq_ignore_ascii_case("content-type"))
            && value
                .as_ref()
                .and_then(|v| v.as_str())
                .is_some_and(is_non_html_media)
    })
}

/// An array literal of response headers whose `Content-Type` is one HTML can't run in.
pub(super) fn literal_headers_non_html(expr: &Expr) -> bool {
    let ExprKind::Array(elements) = &unwrap_parens(expr).kind else {
        return false;
    };
    elements.iter().any(|el| {
        matches!(
            el.key.as_ref().map(|k| &k.kind),
            Some(ExprKind::String(key)) if key.as_str().eq_ignore_ascii_case("content-type")
        ) && matches!(&el.value().kind, ExprKind::String(media) if is_non_html_media(media.as_str()))
    })
}

/// A media type (with any parameters) a browser won't render as HTML.
fn is_non_html_media(media: &str) -> bool {
    let media = media
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(
        media.as_str(),
        "application/json" | "text/plain" | "text/csv" | "application/octet-stream"
    ) || (media.starts_with("application/") && media.ends_with("+json"))
}

/// Map a `@taint-sink <kind> $param` docblock tag's free-text kind to the
/// issue it should raise. Named kinds reuse the issue the matching built-in
/// sink raises (`classify_sink` / `classify_method_sink`); anything else,
/// including typos, falls back to the generic `TaintedInput`.
pub fn taint_sink_issue(kind: &str) -> mir_issues::IssueKind {
    match kind {
        "llm_prompt" => mir_issues::IssueKind::TaintedLlmPrompt,
        "html" => mir_issues::IssueKind::TaintedHtml,
        "ssrf" => mir_issues::IssueKind::TaintedSsrf,
        "ldap" => mir_issues::IssueKind::TaintedLdap,
        "xpath" => mir_issues::IssueKind::TaintedXpath,
        "callable" => mir_issues::IssueKind::TaintedCallable,
        "xml" => mir_issues::IssueKind::TaintedXml,
        "nosql" => mir_issues::IssueKind::TaintedNoSql,
        "regex" => mir_issues::IssueKind::TaintedRegex,
        "environment" => mir_issues::IssueKind::TaintedEnvironment,
        "log" => mir_issues::IssueKind::TaintedLog,
        "header" => mir_issues::IssueKind::TaintedHeader,
        "cookie" => mir_issues::IssueKind::TaintedCookie,
        "sql" => mir_issues::IssueKind::TaintedSql,
        "shell" => mir_issues::IssueKind::TaintedShell,
        "file" => mir_issues::IssueKind::TaintedFile,
        "include" => mir_issues::IssueKind::TaintedInclude,
        "eval" => mir_issues::IssueKind::TaintedEval,
        "unserialize" => mir_issues::IssueKind::TaintedUnserialize,
        other => mir_issues::IssueKind::TaintedInput {
            sink: other.to_string(),
        },
    }
}

/// The taint kind a `@taint-sink <kind>` parameter checks for.
pub fn taint_sink_kind(kind: &str) -> Taint {
    match kind {
        "llm_prompt" => Taint::LLM_PROMPT,
        "html" => Taint::HTML,
        "header" | "log" => Taint::HEADER,
        "cookie" => Taint::COOKIE,
        "sql" => Taint::SQL,
        "shell" => Taint::SHELL,
        "file" | "include" => Taint::FILE,
        "unserialize" => Taint::UNSERIALIZE,
        "eval" => Taint::EVAL,
        "callable" => Taint::CALLABLE,
        "ssrf" => Taint::SSRF,
        "ldap" => Taint::LDAP,
        "xpath" => Taint::XPATH,
        "regex" => Taint::REGEX,
        "environment" => Taint::ENV,
        _ => Taint::OTHER,
    }
}

/// Whether `expr` carries source taint the given sink kind cares about.
/// Parameter labels reaching the sink are recorded in `summary` instead.
#[allow(clippy::too_many_arguments)]
pub fn reaches_sink(
    expr: &Expr,
    sink: Taint,
    issue: &mir_issues::IssueKind,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
    summary: &mut TaintSummary,
) -> bool {
    let sink = if ctx.non_html_response {
        sink.without(Taint::HTML)
    } else {
        sink
    };
    let taint = stringified_taint(expr, ctx, db, file);
    summary.record_param_sinks_via(taint, sink, issue, Some(expr.span), None);
    taint.concrete().intersects(sink)
}

/// The origin a value has, if it is `fopen()` on a literal path naming a file or on
/// `php://output`, a `realpath()`, `escapeshellarg()` or `preg_quote()` result, or a
/// client socket.
pub fn assigned_value_origin(value: &Expr) -> Option<ValueOrigin> {
    let mut value = unwrap_parens(value);
    while let ExprKind::ErrorSuppress(inner) = &value.kind {
        value = unwrap_parens(inner);
    }
    if let Some(quotes) = crate::security::html_escape_call_quotes(value) {
        return Some(quotes.origin());
    }
    let ExprKind::FunctionCall(fc) = &value.kind else {
        return None;
    };
    let name = fc.name.kind.name_bare()?;
    if name.eq_ignore_ascii_case("realpath") {
        return Some(ValueOrigin::CanonicalPath);
    }
    if name.eq_ignore_ascii_case("escapeshellarg") {
        return Some(ValueOrigin::ShellEscaped);
    }
    if name.eq_ignore_ascii_case("preg_quote") {
        return Some(ValueOrigin::RegexQuoted);
    }
    if opens_client_connection(&name.to_ascii_lowercase()) {
        return Some(ValueOrigin::ClientConnection);
    }
    let path = fc
        .args
        .first()
        .filter(|a| a.name.is_none() && !a.unpack())
        .and_then(|a| a.value());
    if name.eq_ignore_ascii_case("fopen")
        && matches!(path.map(|p| &p.kind), Some(ExprKind::String(path))
            if path.as_str().eq_ignore_ascii_case("php://output"))
    {
        return Some(ValueOrigin::OutputStream);
    }
    (name.eq_ignore_ascii_case("fopen")
        && matches!(path.map(|p| &p.kind), Some(ExprKind::String(path)) if {
            let path = path.as_str().to_ascii_lowercase();
            !path.contains("php://") && !path.starts_with("/dev/")
        }))
    .then_some(ValueOrigin::FileHandle)
}

/// What a `header()` call makes of the response type: `Some(true)` for a literal content type
/// HTML can't run in, `Some(false)` for any other content type or an unknown header, `None` for
/// another named header.
pub fn header_sets_non_html(args: &[php_ast::owned::Arg]) -> Option<bool> {
    let Some(value) = args.first().filter(|a| !a.unpack()).and_then(|a| a.value()) else {
        return Some(false);
    };
    let mut prefix = value;
    while let ExprKind::Binary(b) = &prefix.kind {
        if b.op != php_ast::ast::BinaryOp::Concat {
            break;
        }
        prefix = &b.left;
    }
    let (text, complete) = match &prefix.kind {
        ExprKind::String(s) => (s.as_str(), std::ptr::eq(prefix, value)),
        ExprKind::InterpolatedString(parts) => match parts.first() {
            Some(php_ast::owned::StringPart::Literal(s)) => (s.as_str(), false),
            _ => return Some(false),
        },
        _ => return Some(false),
    };
    let text = text.to_ascii_lowercase();
    let Some(media) = text.strip_prefix("content-type:") else {
        return (!text.contains(':')).then_some(false);
    };
    let media = match media.split_once(';') {
        Some((media, _)) => media,
        None if complete => media,
        None => return Some(false),
    };
    Some(is_non_html_media(media))
}

// ---------------------------------------------------------------------------
// Mass assignment
// ---------------------------------------------------------------------------

/// Report a write whose target name user input chooses: `$obj->$k = $v`, `$$k = $v`,
/// `$_SESSION[$k] = $v`.
pub fn check_mass_assignment(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    target: &Expr,
    ctx: &FlowState,
    span: php_ast::Span,
) {
    let (name, what) = match &target.kind {
        ExprKind::PropertyAccess(pa) => (&pa.property, "property name"),
        ExprKind::VariableVariable(inner) => (&**inner, "variable name"),
        ExprKind::ArrayAccess(aa) if matches!(&aa.array.kind, ExprKind::Variable(v) if v.trim_start_matches('$') == "_SESSION") => {
            match &aa.index {
                Some(index) => (index, "$_SESSION key"),
                None => return,
            }
        }
        _ => return,
    };
    if has_literal_prefix(name) || !crate::security::is_request_input(name, ctx, ea.db) {
        return;
    }
    if expr_taint(name, ctx, ea.db, &ea.file)
        .concrete()
        .intersects(Taint::CALLABLE)
    {
        let issue = mir_issues::IssueKind::TaintedMassAssignment {
            target: what.to_string(),
        };
        ea.emit_taint(issue, span, name, Taint::CALLABLE, ctx);
    }
}

/// Report every request field handed to an Eloquent method that fills attributes from it:
/// `User::create($request->all())` on a model whose `$guarded` is empty and that lists no
/// `$fillable`, `forceFill()` and `forceCreate()` on any model, and a query builder's `update()`
/// or `insert()`, which never consult the model's guard. The client can then set `is_admin`.
pub fn check_eloquent_mass_assignment(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    fqcn: &str,
    method_lower: &str,
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    span: php_ast::Span,
) {
    const MODEL: &str = "Illuminate\\Database\\Eloquent\\Model";
    let is_a = |base: &str| {
        fqcn.eq_ignore_ascii_case(base) || crate::db::extends_or_implements(ea.db, fqcn, base)
    };
    let model = is_a(MODEL);
    let builder = is_a("Illuminate\\Database\\Eloquent\\Builder")
        || is_a("Illuminate\\Database\\Query\\Builder");
    if !model && !builder {
        return;
    }
    let index = match method_lower {
        "forcefill" | "forcecreate" | "forcecreatequietly" => 0,
        "update" | "insert" if builder => 0,
        "fill" | "create" | "createquietly" | "make" | "update" if model => 0,
        "firstorcreate" | "firstornew" | "updateorcreate" if model => 1,
        _ => return,
    };
    if !method_lower.starts_with("force") && model && !unguarded_model(ea.db, fqcn) {
        return;
    }
    let Some(value) = args
        .get(index)
        .filter(|a| a.name.is_none() && !a.unpack())
        .and_then(|a| a.value())
    else {
        return;
    };
    if crate::security::is_whole_request(value, ctx, ea.db, &ea.file) {
        let issue = mir_issues::IssueKind::TaintedMassAssignment {
            target: "model attributes".to_string(),
        };
        ea.emit_taint(issue, span, value, Taint::ALL, ctx);
    }
}

/// A model whose `$guarded` is empty and whose `$fillable` lists nothing, so every attribute is
/// mass assignable.
fn unguarded_model(db: &dyn crate::db::MirDatabase, fqcn: &str) -> bool {
    // `None` when no class in the chain declares the property.
    let default_is_empty = |name: &str| {
        let (declarer, prop) =
            crate::db::find_property_in_chain(db, crate::db::Fqcn::from_str(db, fqcn), name)?;
        let file = db.lookup_source_file(prop.location.as_ref()?.file.as_ref())?;
        Some(
            crate::db::fixed_props::file_empty_array_props(db, file)
                .contains(&(mir_types::Name::new(&declarer), mir_types::Name::new(name))),
        )
    };
    default_is_empty("guarded") == Some(true) && default_is_empty("fillable") != Some(false)
}

/// Report tainted data written to an entry of `$_ENV` or `$_SERVER` the app reads its
/// environment from: `$_SERVER['APP_ENV'] = $request->query->get('env')`. Entries the client
/// already controls, such as `$_SERVER['REQUEST_URI']`, and computed keys aren't reported.
pub fn check_environment_write(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    target: &Expr,
    value: &Expr,
    ctx: &FlowState,
    span: php_ast::Span,
) {
    let ExprKind::ArrayAccess(aa) = &target.kind else {
        return;
    };
    let ExprKind::Variable(array) = &aa.array.kind else {
        return;
    };
    let names_environment = match (
        array.trim_start_matches('$'),
        aa.index.as_ref().map(|i| &i.kind),
    ) {
        ("_ENV", Some(ExprKind::String(_))) => true,
        ("_SERVER", Some(ExprKind::String(key))) => {
            !is_request_server_key(key.as_str()) && !is_cgi_request_key(key.as_str())
        }
        _ => false,
    };
    if !names_environment {
        return;
    }
    let issue = mir_issues::IssueKind::TaintedEnvironment;
    let values = crate::security_value::Values {
        ctx,
        db: ea.db,
        file: &ea.file,
    };
    // A request value cast to a number still switches a flag such as `APP_DEBUG`.
    if reaches_sink(
        value,
        Taint::ENV,
        &issue,
        ctx,
        ea.db,
        &ea.file,
        ea.taint_summary,
    ) || contains_request_value(value, &values)
    {
        ea.emit_taint(issue, span, value, Taint::ENV, ctx);
    }
}

/// CGI variables describing the request, which front controllers rewrite behind proxies.
fn is_cgi_request_key(key: &str) -> bool {
    matches!(
        key,
        "SCRIPT_FILENAME"
            | "SCRIPT_NAME"
            | "DOCUMENT_ROOT"
            | "SERVER_NAME"
            | "SERVER_PORT"
            | "SERVER_ADDR"
            | "SERVER_PROTOCOL"
            | "REMOTE_ADDR"
            | "REMOTE_PORT"
            | "HTTPS"
            | "REQUEST_SCHEME"
    )
}

/// Report spreading an array whose keys user input chooses into a call, which PHP 8 maps to
/// named parameters: `f(...$_POST)`.
pub fn check_named_arg_spread(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    value: &Expr,
    ctx: &FlowState,
    span: php_ast::Span,
) {
    if crate::db::db_php_version(ea.db) < crate::php_version::PhpVersion::new(8, 0)
        || !crate::security::is_request_input(value, ctx, ea.db)
        || !may_have_string_keys(value, ctx)
    {
        return;
    }
    let whole = expr_taint(value, ctx, ea.db, &ea.file);
    if iteration_key_taint(value, whole, ctx, ea.db, &ea.file)
        .concrete()
        .intersects(Taint::CALLABLE)
    {
        let issue = mir_issues::IssueKind::TaintedMassAssignment {
            target: "array keys spread into named arguments".to_string(),
        };
        ea.emit_taint(issue, span, value, Taint::CALLABLE, ctx);
    }
}

/// `'prefix_' . $x` or `"prefix_$x"`: a name confined to its literal prefix.
fn has_literal_prefix(expr: &Expr) -> bool {
    literal_prefix(expr).is_some_and(|prefix| !prefix.is_empty())
}

/// The literal text a concatenation or interpolated string starts with.
fn literal_prefix(expr: &Expr) -> Option<&str> {
    let mut first = unwrap_parens(expr);
    while let ExprKind::Binary(b) = &first.kind {
        if b.op != php_ast::ast::BinaryOp::Concat {
            break;
        }
        first = unwrap_parens(&b.left);
    }
    match &first.kind {
        ExprKind::String(s) if !std::ptr::eq(first, unwrap_parens(expr)) => Some(s.as_str()),
        ExprKind::InterpolatedString(_) => {
            match crate::ast_ext::StringPartsExt::string_parts(&first.kind).first() {
                Some(StringPart::Literal(s)) => Some(s.as_str()),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Fields of a CSV row a spreadsheet may read as a formula: each element of a literal row
/// unless it starts with literal text that isn't `=`, `+`, `-`, `@`, tab or carriage return,
/// or a whole request array.
fn csv_formula_fields(row: &Expr) -> Vec<(&Expr, SinkKind)> {
    match &unwrap_parens(row).kind {
        ExprKind::Array(elements) => elements
            .iter()
            .map(|element| element.value())
            .filter(|value| {
                literal_prefix(value).is_none_or(|prefix| {
                    prefix.is_empty() || prefix.starts_with(['=', '+', '-', '@', '\t', '\r'])
                })
            })
            .map(|value| (value, SinkKind::Csv))
            .collect(),
        ExprKind::Variable(name)
            if matches!(
                name.trim_start_matches('$'),
                "_GET" | "_POST" | "_REQUEST" | "_COOKIE"
            ) =>
        {
            vec![(row, SinkKind::Csv)]
        }
        _ => Vec::new(),
    }
}

fn may_have_string_keys(value: &Expr, ctx: &FlowState) -> bool {
    use mir_types::Atomic;
    let ExprKind::Variable(name) = &unwrap_parens(value).kind else {
        return false;
    };
    ctx.get_var(name).types.iter().any(|atom| match atom {
        Atomic::TArray { key, .. } | Atomic::TNonEmptyArray { key, .. } => {
            !key.types.iter().all(|k| k.is_int())
        }
        Atomic::TKeyedArray { is_list, .. } => !is_list,
        Atomic::TMixed => true,
        _ => false,
    })
}

// ---------------------------------------------------------------------------
// Argument injection
// ---------------------------------------------------------------------------

/// Classes whose constructor takes a program and its arguments as an array: Symfony's `Process`.
pub fn runs_program_directly(db: &dyn crate::db::MirDatabase, fqcn: &str) -> bool {
    let base = "Symfony\\Component\\Process\\Process";
    fqcn.eq_ignore_ascii_case(base) || crate::db::extends_or_implements(db, fqcn, base)
}

/// Report a tainted argument of a program run without a shell (`proc_open(['git', 'clone',
/// $url])`) that can start with `-` and so pass an option, unless a `--` comes before it.
pub fn check_command_arguments(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    command: &Expr,
    ctx: &FlowState,
    span: php_ast::Span,
) {
    let ExprKind::Array(elements) = &unwrap_parens(command).kind else {
        return;
    };
    for element in elements.iter().skip(1) {
        if element.is_spread() || element.key.is_some() {
            return;
        }
        let value = element.value();
        if matches!(&value.kind, ExprKind::String(s) if s.as_str() == "--") {
            return;
        }
        if !may_start_with_dash(value, ctx) {
            continue;
        }
        let issue = mir_issues::IssueKind::TaintedCommandArgument;
        if reaches_sink(
            value,
            Taint::SHELL,
            &issue,
            ctx,
            ea.db,
            &ea.file,
            ea.taint_summary,
        ) {
            ea.emit_taint(issue, span, value, Taint::SHELL, ctx);
            return;
        }
    }
}

/// Report a tainted value quoted with `escapeshellarg()` as a word of a shell command
/// (`'sendmail -t ' . escapeshellarg($to)`): quoting keeps it one word, but one starting with
/// `-` still passes an option. Not reported after a `--` word.
pub fn check_escaped_command_arguments(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    command: &Expr,
    ctx: &FlowState,
    span: php_ast::Span,
) {
    let file = ea.file.clone();
    let values = crate::security_value::Values {
        ctx,
        db: ea.db,
        file: &file,
    };
    if check_escapeshellcmd_arguments(ea, command, ctx, span) {
        return;
    }
    let mut alternatives = rustc_hash::FxHashMap::default();
    property_formats(command, &values, &mut alternatives);
    // Each format a property may hold is checked; one reported variant is enough.
    let variants = alternatives.values().map(|v| v.len()).max().unwrap_or(1);
    for variant in 0..variants {
        let formats = alternatives
            .iter()
            .map(|(start, texts)| (*start, Arc::clone(&texts[variant.min(texts.len() - 1)])))
            .collect();
        if check_escaped_command_variant(ea, command, ctx, span, &formats) {
            return;
        }
    }
}

fn check_escaped_command_variant(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    command: &Expr,
    ctx: &FlowState,
    span: php_ast::Span,
    formats: &rustc_hash::FxHashMap<u32, Arc<str>>,
) -> bool {
    use crate::security::CommandPart;
    let mut parts = Vec::new();
    shell_command_parts(command, &mut parts, ea.db, &ea.file, formats);
    let mut before = String::new();
    for part in parts {
        let value = match part {
            CommandPart::Text(text) => {
                before.push_str(text);
                continue;
            }
            CommandPart::Value(value) => value,
        };
        let starts_word = before.ends_with(char::is_whitespace);
        let is_program = before.trim().is_empty();
        let after_separator = before.split_whitespace().any(|word| word == "--");
        before.push('x');
        let ExprKind::FunctionCall(fc) = &unwrap_parens(value).kind else {
            continue;
        };
        if !starts_word || is_program || after_separator {
            continue;
        }
        if !fc.name.kind.name_bare().is_some_and(|n| {
            n.trim_start_matches('\\')
                .eq_ignore_ascii_case("escapeshellarg")
        }) {
            continue;
        }
        let Some(escaped) = fc
            .args
            .first()
            .filter(|a| !a.unpack())
            .and_then(|a| a.value())
        else {
            continue;
        };
        if !may_start_with_dash(escaped, ctx) {
            continue;
        }
        let issue = mir_issues::IssueKind::TaintedCommandArgument;
        if reaches_sink(
            escaped,
            Taint::SHELL,
            &issue,
            ctx,
            ea.db,
            &ea.file,
            ea.taint_summary,
        ) {
            ea.emit_taint(issue, span, escaped, Taint::SHELL, ctx);
            return true;
        }
    }
    false
}

/// Report request data inside `escapeshellcmd()`: it escapes shell metacharacters but doesn't
/// quote, so spaces in the value still add arguments (`-o /var/www/x.php`) to the command.
fn check_escapeshellcmd_arguments(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    command: &Expr,
    ctx: &FlowState,
    span: php_ast::Span,
) -> bool {
    use crate::security::CommandPart;
    let mut parts = Vec::new();
    crate::security::command_parts(command, &mut parts);
    for part in parts {
        let CommandPart::Value(value) = part else {
            continue;
        };
        let ExprKind::FunctionCall(fc) = &unwrap_parens(value).kind else {
            continue;
        };
        let escapes_command = fc.name.kind.name_bare().is_some_and(|n| {
            n.trim_start_matches('\\')
                .eq_ignore_ascii_case("escapeshellcmd")
        });
        let Some(inner) = fc
            .args
            .first()
            .filter(|a| escapes_command && !a.unpack())
            .and_then(|a| a.value())
        else {
            continue;
        };
        let mut inner_parts = Vec::new();
        crate::security::command_parts(inner, &mut inner_parts);
        let mut before = String::new();
        for inner_part in inner_parts {
            let argument = match inner_part {
                CommandPart::Text(text) => {
                    before.push_str(text);
                    continue;
                }
                CommandPart::Value(argument) => argument,
            };
            // Data that starts the command picks the program itself.
            let issue = if before.trim().is_empty() {
                mir_issues::IssueKind::TaintedShell
            } else {
                mir_issues::IssueKind::TaintedCommandArgument
            };
            before.push('x');
            if reaches_sink(
                argument,
                Taint::SHELL,
                &issue,
                ctx,
                ea.db,
                &ea.file,
                ea.taint_summary,
            ) {
                ea.emit_taint(issue, span, argument, Taint::SHELL, ctx);
                return true;
            }
        }
    }
    false
}

/// Whether a command argument can begin with `-`: not after a literal prefix or a dash check.
fn may_start_with_dash(value: &Expr, ctx: &FlowState) -> bool {
    let dash_checked = matches!(&unwrap_parens(value).kind, ExprKind::Variable(v)
        if ctx.has_value_origin(v, ValueOrigin::NoLeadingDash));
    !has_literal_prefix(value) && !dash_checked
}

/// The formats each `sprintf()` in a command may take from a private property holding only
/// literals (`sprintf($this->cmd, ...)`), keyed by the format expression's start.
fn property_formats(
    expr: &Expr,
    values: &crate::security_value::Values<'_>,
    out: &mut rustc_hash::FxHashMap<u32, Arc<[Arc<str>]>>,
) {
    match &unwrap_parens(expr).kind {
        ExprKind::Binary(b) if b.op == php_ast::ast::BinaryOp::Concat => {
            property_formats(&b.left, values, out);
            property_formats(&b.right, values, out);
        }
        ExprKind::FunctionCall(fc) => {
            let Some(format) = fc.args.first().and_then(|a| a.value()) else {
                return;
            };
            if let Some(texts) = values.literal_property(unwrap_parens(format)) {
                out.insert(format.span.start, texts);
            }
        }
        _ => {}
    }
}

/// [`crate::security::command_parts`], with `sprintf()` on a literal format split at its
/// conversions: `sprintf('file -b %s', escapeshellarg($path))`.
fn shell_command_parts<'e>(
    expr: &'e Expr,
    out: &mut Vec<crate::security::CommandPart<'e>>,
    db: &dyn crate::db::MirDatabase,
    file: &str,
    formats: &'e rustc_hash::FxHashMap<u32, Arc<str>>,
) {
    use crate::security::CommandPart;
    match &unwrap_parens(expr).kind {
        ExprKind::Binary(b) if b.op == php_ast::ast::BinaryOp::Concat => {
            shell_command_parts(&b.left, out, db, file, formats);
            shell_command_parts(&b.right, out, db, file, formats);
        }
        ExprKind::FunctionCall(fc) => {
            let is_sprintf = fc
                .name
                .kind
                .function_ref(db, file)
                .and_then(|f| {
                    f.global_name(db, file)
                        .map(|n| n.eq_ignore_ascii_case("sprintf"))
                })
                .unwrap_or(false);
            let plain = !fc.args.iter().any(|a| a.unpack() || a.name.is_some());
            let format = fc.args.first().and_then(|a| a.value());
            let format_text = format.and_then(|f| match &f.kind {
                ExprKind::String(text) => Some(text.as_str()),
                _ => formats.get(&f.span.start).map(|text| &**text),
            });
            match format_text {
                Some(format) if is_sprintf && plain => {
                    let args: Vec<&Expr> = fc.args[1..].iter().filter_map(|a| a.value()).collect();
                    format_parts(format, &args, out);
                }
                _ => out.push(CommandPart::Value(expr)),
            }
        }
        _ => crate::security::command_parts(expr, out),
    }
}

/// The parts of `sprintf()` arguments whose format is a literal string, without named or
/// unpacked arguments. Returns whether they could be split.
pub(crate) fn literal_format_parts<'e>(
    args: &'e [php_ast::owned::Arg],
    out: &mut Vec<crate::security::CommandPart<'e>>,
) -> bool {
    if args.iter().any(|a| a.unpack() || a.name.is_some()) {
        return false;
    }
    let Some(ExprKind::String(format)) = args.first().and_then(|a| a.value()).map(|f| &f.kind)
    else {
        return false;
    };
    let values: Vec<&Expr> = args[1..].iter().filter_map(|a| a.value()).collect();
    format_parts(format.as_str(), &values, out);
    true
}

/// The literal text and `%s` arguments of a `sprintf()` format; other conversions print a number.
fn format_parts<'e>(
    format: &'e str,
    args: &[&'e Expr],
    out: &mut Vec<crate::security::CommandPart<'e>>,
) {
    use crate::security::CommandPart;
    let bytes = format.as_bytes();
    let (mut next_arg, mut literal_start, mut i) = (0, 0, 0);
    while i < bytes.len() {
        if bytes[i] != b'%' {
            i += 1;
            continue;
        }
        out.push(CommandPart::Text(&format[literal_start..i]));
        if bytes.get(i + 1) == Some(&b'%') {
            out.push(CommandPart::Text("%"));
            i += 2;
            literal_start = i;
            continue;
        }
        let mut j = i + 1;
        while j < bytes.len() && !bytes[j].is_ascii_alphabetic() {
            j += 1;
        }
        let spec = &format[i + 1..j.min(bytes.len())];
        let index = match spec.split_once('$') {
            Some((position, _)) => position
                .parse::<usize>()
                .ok()
                .and_then(|p| p.checked_sub(1)),
            None => {
                next_arg += 1;
                Some(next_arg - 1)
            }
        };
        match (bytes.get(j), index.and_then(|n| args.get(n))) {
            (Some(b's'), Some(arg)) => out.push(CommandPart::Value(arg)),
            _ => out.push(CommandPart::Text("0")),
        }
        i = j + 1;
        literal_start = i.min(bytes.len());
    }
    out.push(CommandPart::Text(&format[literal_start.min(bytes.len())..]));
}

/// Clear a variable's or literal key's taint where `cond` evaluating to `holds` proves it falsy
/// (`!$x`, `empty($x['k'])`): `null`, `''`, `'0'`, `0`, `false` and `[]` carry no payload.
pub fn clear_falsy_taint(cond: &Expr, holds: bool, ctx: &mut FlowState) {
    let falsy = match &unwrap_parens(cond).kind {
        ExprKind::UnaryPrefix(u) if u.op == php_ast::ast::UnaryPrefixOp::BooleanNot => {
            return clear_falsy_taint(&u.operand, !holds, ctx);
        }
        ExprKind::Empty(inner) if holds => unwrap_parens(inner),
        ExprKind::Variable(_) | ExprKind::ArrayAccess(_) if !holds => unwrap_parens(cond),
        _ => return,
    };
    match &falsy.kind {
        ExprKind::Variable(var) if !is_superglobal(var.trim_start_matches('$')) => {
            if !ctx.var_taint(var).is_empty() {
                ctx.set_var_taint(var, Taint::NONE);
            }
        }
        ExprKind::ArrayAccess(aa) => {
            let ExprKind::Variable(var) = &aa.array.kind else {
                return;
            };
            let Some(key) = crate::expr::assignment::literal_key_name(aa.index.as_ref()) else {
                return;
            };
            if !ctx.raw_key_taint(var, key).is_empty() {
                ctx.guard_element_taint(var, key, Taint::ALL);
            }
        }
        _ => {}
    }
}

/// Record a parameter still holding its argument that `is_array($param)` evaluating to `holds`,
/// or a scalar or object check, proves isn't an array.
pub fn note_non_array_param(cond: &Expr, holds: bool, ctx: &mut FlowState) {
    if !ctx.summarizing_taint {
        return;
    }
    let ExprKind::FunctionCall(fc) = &unwrap_parens(cond).kind else {
        return;
    };
    let Some(name) = fc.name.kind.name_bare() else {
        return;
    };
    let proves = match crate::util::php_ident_lowercase(name).as_str() {
        "is_array" | "is_iterable" | "is_countable" => !holds,
        "is_object" | "is_string" | "is_int" | "is_integer" | "is_long" | "is_float"
        | "is_double" | "is_bool" | "is_numeric" | "is_scalar" | "is_null" | "is_resource" => holds,
        _ => false,
    };
    let Some(ExprKind::Variable(var)) =
        crate::taint_guard::positional_arg(&fc.args, 0).map(|a| &unwrap_parens(a).kind)
    else {
        return;
    };
    if !proves || fc.args.len() != 1 || ctx.written_after_declaration(var) {
        return;
    }
    let var = var.trim_start_matches('$');
    if let Some(slot) = ctx.param_slots.iter().position(|p| p.as_str() == var) {
        ctx.non_array_params |= 1 << slot;
    }
}

/// Record a parameter still holding its argument as truthy or falsy where `$param` is `holds`.
pub fn note_param_truthiness(cond: &Expr, holds: bool, ctx: &mut FlowState) {
    if !ctx.summarizing_taint {
        return;
    }
    let ExprKind::Variable(var) = &unwrap_parens(cond).kind else {
        return;
    };
    if ctx.written_after_declaration(var) {
        return;
    }
    let var = var.trim_start_matches('$');
    if let Some(slot) = ctx.param_slots.iter().position(|p| p.as_str() == var) {
        if holds {
            ctx.truthy_params |= 1 << slot;
        } else {
            ctx.falsy_params |= 1 << slot;
        }
    }
}

/// Record that a variable can't start with `-` where `cond` evaluating to `holds` proves it:
/// `!str_starts_with($x, '-')`, `$x[0] !== '-'`, `str_starts_with($x, 'https://')`.
pub fn mark_dash_checked(cond: &Expr, holds: bool, ctx: &mut FlowState) {
    let is_dash = |e: &Expr| matches!(&e.kind, ExprKind::String(s) if s.as_str() == "-");
    // The variable, and whether `cond` holding means it starts with `-`.
    let checked: Option<(&str, bool)> = match &unwrap_parens(cond).kind {
        ExprKind::FunctionCall(fc)
            if fc
                .name
                .kind
                .name_bare()
                .is_some_and(|n| n.eq_ignore_ascii_case("str_starts_with")) =>
        {
            match (
                positional_value(&fc.args, 0).map(|v| &v.kind),
                positional_value(&fc.args, 1),
            ) {
                (Some(ExprKind::Variable(v)), Some(prefix)) if is_dash(prefix) => {
                    Some((&**v, true))
                }
                (Some(ExprKind::Variable(v)), Some(prefix)) => match &prefix.kind {
                    ExprKind::String(s) if !s.is_empty() && !s.as_str().starts_with('-') => {
                        holds.then_some((&**v, false))
                    }
                    _ => None,
                },
                _ => None,
            }
        }
        ExprKind::Binary(b) => {
            let equal = match b.op {
                php_ast::ast::BinaryOp::Identical | php_ast::ast::BinaryOp::Equal => true,
                php_ast::ast::BinaryOp::NotIdentical | php_ast::ast::BinaryOp::NotEqual => false,
                _ => return,
            };
            let (subject, literal) = (unwrap_parens(&b.left), unwrap_parens(&b.right));
            let (subject, literal) =
                if matches!(subject.kind, ExprKind::String(_) | ExprKind::Int(_)) {
                    (literal, subject)
                } else {
                    (subject, literal)
                };
            first_char_subject(subject, literal).map(|v| (v, equal))
        }
        _ => None,
    };
    if let Some((var, means_dash)) = checked {
        if holds != means_dash {
            ctx.mark_value_origin(var, ValueOrigin::NoLeadingDash);
        }
    }
}

/// Record that a path holds no `..` where `cond` evaluating to `holds` proves it:
/// `str_contains($p, '..')` or `strpos($p, '..') !== false` failing, or no `..` among the
/// segments of `explode('/', $p)` in `in_array()` or `array_intersect()`.
pub fn mark_dot_segments_checked(cond: &Expr, holds: bool, ctx: &mut FlowState) {
    let checked: Option<(&str, bool)> = match &unwrap_parens(cond).kind {
        ExprKind::FunctionCall(_) => dot_segment_test(cond).map(|v| (v, true)),
        ExprKind::Binary(b) => {
            let (call, literal) = match (&b.left.kind, &b.right.kind) {
                (_, ExprKind::Bool(v)) => (&b.left, *v),
                (ExprKind::Bool(v), _) => (&b.right, *v),
                _ => return,
            };
            let equal = match b.op {
                php_ast::ast::BinaryOp::Identical | php_ast::ast::BinaryOp::Equal => true,
                php_ast::ast::BinaryOp::NotIdentical | php_ast::ast::BinaryOp::NotEqual => false,
                _ => return,
            };
            // `strpos()` finds `..` when it returns anything but false, also at offset 0.
            let found_when_true = equal == literal;
            match &unwrap_parens(call).kind {
                ExprKind::FunctionCall(fc)
                    if fc.name.kind.name_bare().is_some_and(|n| {
                        n.eq_ignore_ascii_case("strpos") || n.eq_ignore_ascii_case("stripos")
                    }) && !literal =>
                {
                    dot_segment_needle(&fc.args).map(|v| (v, found_when_true))
                }
                _ => dot_segment_test(call).map(|v| (v, found_when_true)),
            }
        }
        _ => None,
    };
    if let Some((var, means_dots)) = checked {
        if holds != means_dots {
            ctx.mark_value_origin(var, ValueOrigin::NoDotSegments);
        }
    }
}

/// The variable a call returning true when it holds `..` tests: `str_contains($p, '..')`,
/// `in_array('..', explode('/', $p))`, `array_intersect(explode('/', $p), ['.', '..'])`.
fn dot_segment_test(call: &Expr) -> Option<&str> {
    let ExprKind::FunctionCall(fc) = &unwrap_parens(call).kind else {
        return None;
    };
    let name = fc
        .name
        .kind
        .name_bare()?
        .trim_start_matches('\\')
        .to_ascii_lowercase();
    let is_dots = |e: Option<&Expr>| matches!(e.map(|e| &e.kind), Some(ExprKind::String(s)) if s.as_str() == "..");
    let lists_dots = |e: Option<&Expr>| {
        matches!(e.map(|e| &e.kind), Some(ExprKind::Array(items))
            if items.iter().any(|item| is_dots(Some(item.value()))))
    };
    match name.as_str() {
        "str_contains" => dot_segment_needle(&fc.args),
        "in_array" if is_dots(positional_value(&fc.args, 0)) => {
            exploded(positional_value(&fc.args, 1))
        }
        "array_intersect" => {
            let (a, b) = (positional_value(&fc.args, 0), positional_value(&fc.args, 1));
            if lists_dots(b) {
                exploded(a)
            } else if lists_dots(a) {
                exploded(b)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// `$p` of `explode('/', $p)`.
fn exploded(e: Option<&Expr>) -> Option<&str> {
    let ExprKind::FunctionCall(inner) = &unwrap_parens(e?).kind else {
        return None;
    };
    if !inner.name.kind.name_bare()?.eq_ignore_ascii_case("explode") {
        return None;
    }
    match &positional_value(&inner.args, 1)?.kind {
        ExprKind::Variable(v) => Some(&**v),
        _ => None,
    }
}

/// `$p` of `str_contains($p, '..')` or `strpos($p, '..')`.
fn dot_segment_needle(args: &[php_ast::owned::Arg]) -> Option<&str> {
    match (
        positional_value(args, 0).map(|v| &v.kind),
        positional_value(args, 1).map(|v| &v.kind),
    ) {
        (Some(ExprKind::Variable(v)), Some(ExprKind::String(needle)))
            if needle.as_str() == ".." =>
        {
            Some(&**v)
        }
        _ => None,
    }
}

/// A path that starts with literal text, a base directory, and whose tainted parts were all
/// checked to hold no `..`: `"pages/$page.php"` after rejecting `..` in `$page`.
pub fn path_confined_to_base(
    path: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> bool {
    use crate::security::CommandPart;
    let mut parts = Vec::new();
    crate::security::command_parts(path, &mut parts);
    let tainted = |value: &Expr| {
        expr_taint(value, ctx, db, file)
            .concrete()
            .intersects(Taint::FILE)
    };
    let Some(first_tainted) = parts
        .iter()
        .position(|part| matches!(part, CommandPart::Value(v) if tainted(v)))
    else {
        return false;
    };
    // A base directory comes first: literal text other than a bare `/` or a stream wrapper, or
    // an untainted value such as `__DIR__`.
    let base = &parts[..first_tainted];
    let based = base.iter().any(|part| match part {
        CommandPart::Text(t) => !t.is_empty() && *t != "/",
        CommandPart::Value(_) => true,
    }) && !base
        .iter()
        .any(|part| matches!(part, CommandPart::Text(t) if t.contains("://")));
    based
        && parts.iter().all(|part| match part {
            CommandPart::Text(_) => true,
            CommandPart::Value(value) => {
                matches!(&unwrap_parens(value).kind, ExprKind::Variable(v)
                    if ctx.has_value_origin(v, ValueOrigin::NoDotSegments))
                    || !tainted(value)
            }
        })
}

fn positional_value(args: &[php_ast::owned::Arg], index: usize) -> Option<&Expr> {
    args.get(index)
        .filter(|a| a.name.is_none() && !a.unpack())
        .and_then(|a| a.value())
}

/// The variable whose first character `subject` compared with `literal` tests for `-`:
/// `$x[0] === '-'`, `substr($x, 0, 1) === '-'`, `strpos($x, '-') === 0`.
fn first_char_subject<'e>(subject: &'e Expr, literal: &Expr) -> Option<&'e str> {
    let var = |e: &'e Expr| match &e.kind {
        ExprKind::Variable(v) => Some(&**v),
        _ => None,
    };
    let int =
        |e: Option<&Expr>, n: i64| matches!(e.map(|e| &e.kind), Some(ExprKind::Int(i)) if *i == n);
    let dash = |e: Option<&Expr>| matches!(e.map(|e| &e.kind), Some(ExprKind::String(s)) if s.as_str() == "-");
    match &subject.kind {
        ExprKind::ArrayAccess(aa) if int(aa.index.as_ref(), 0) && dash(Some(literal)) => {
            var(&aa.array)
        }
        ExprKind::FunctionCall(fc) => {
            let name = fc.name.kind.name_bare()?.to_ascii_lowercase();
            let arg = |i: usize| fc.args.get(i).and_then(|a| a.value());
            match name.as_str() {
                "substr" if int(arg(1), 0) && int(arg(2), 1) && dash(Some(literal)) => var(arg(0)?),
                "strpos" if dash(arg(1)) && int(Some(literal), 0) => var(arg(0)?),
                _ => None,
            }
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// NoSQL
// ---------------------------------------------------------------------------

/// The `$where` clauses of a filter array literal, also inside `$and`, `$or` and nested arrays.
fn where_clauses<'e>(filter: &'e Expr, out: &mut Vec<&'e Expr>) {
    let ExprKind::Array(elements) = &unwrap_parens(filter).kind else {
        return;
    };
    for element in elements {
        match element.key.as_ref().map(|k| &k.kind) {
            Some(ExprKind::String(k)) if k.as_str() == "$where" => out.push(element.value()),
            _ => where_clauses(element.value(), out),
        }
    }
}

/// An array literal with a `$where` clause that isn't a literal string, to follow into the
/// variable it's assigned to.
pub fn has_dynamic_where_clause(value: &Expr) -> bool {
    let mut clauses = Vec::new();
    where_clauses(value, &mut clauses);
    clauses.iter().any(|c| {
        !matches!(
            unwrap_parens(c).kind,
            ExprKind::String(_) | ExprKind::Nowdoc(_)
        )
    })
}

/// The filter a `MongoDB\Collection` query or write method takes.
pub fn mongo_filter_arg<'e>(
    db: &dyn crate::db::MirDatabase,
    fqcn: &str,
    method_lower: &str,
    args: &'e [php_ast::owned::Arg],
) -> Option<&'e Expr> {
    let base = "MongoDB\\Collection";
    if !(fqcn.eq_ignore_ascii_case(base) || crate::db::extends_or_implements(db, fqcn, base)) {
        return None;
    }
    let index = match method_lower {
        "find" | "findone" | "findoneanddelete" | "findoneandreplace" | "findoneandupdate"
        | "updateone" | "updatemany" | "deleteone" | "deletemany" | "replaceone"
        | "countdocuments" | "count" => 0,
        "distinct" => 1,
        _ => return None,
    };
    args.get(index)
        .filter(|a| a.name.is_none() && !a.unpack())
        .and_then(|a| a.value())
}

/// Report a request value that may be an array in a MongoDB filter: `?user[$ne]=x` turns
/// `['user' => $_GET['user']]` into an operator query that matches every document.
pub fn check_mongo_filter(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    filter: &Expr,
    ctx: &FlowState,
    span: php_ast::Span,
) {
    let issue = mir_issues::IssueKind::TaintedNoSql;
    let mut clauses = Vec::new();
    where_clauses(filter, &mut clauses);
    if let ExprKind::Variable(name) = &unwrap_parens(filter).kind {
        if ctx.has_value_origin(name, crate::flow_state::ValueOrigin::NoSqlWhere) {
            clauses.push(filter);
        }
    }
    for clause in clauses {
        if reaches_sink(
            clause,
            Taint::OTHER,
            &issue,
            ctx,
            ea.db,
            &ea.file,
            ea.taint_summary,
        ) {
            ea.emit_taint(issue.clone(), clause.span, clause, Taint::OTHER, ctx);
        }
    }
    let ExprKind::Array(elements) = &unwrap_parens(filter).kind else {
        return;
    };
    for element in elements {
        if matches!(
            element.key.as_ref().map(|k| &k.kind),
            Some(ExprKind::String(k)) if k.as_str() == "$where"
        ) {
            continue;
        }
        let value = unwrap_parens(element.value());
        let may_be_array = match &value.kind {
            ExprKind::ArrayAccess(_) => crate::security::is_request_input(value, ctx, ea.db),
            ExprKind::Variable(name) => ctx
                .get_var(name)
                .types
                .iter()
                .any(|atom| atom.is_array() || matches!(atom, mir_types::Atomic::TMixed)),
            _ => false,
        };
        if may_be_array
            && !expr_taint(value, ctx, ea.db, &ea.file)
                .concrete()
                .is_empty()
        {
            ea.emit_taint(issue, span, value, Taint::OTHER, ctx);
            return;
        }
    }
}

/// Whether `extract()` flags keep existing variables: `EXTR_SKIP`, or a prefix on every name.
pub fn extract_keeps_existing_vars(args: &[php_ast::owned::Arg]) -> bool {
    let flags = args
        .iter()
        .enumerate()
        .find_map(|(i, a)| match &a.name {
            Some(name) => (crate::parser::name_to_string_owned(name) == "flags").then_some(a),
            None => (i == 1).then_some(a),
        })
        .and_then(|a| a.value());
    let mut names = Vec::new();
    if let Some(flags) = flags {
        collect_flag_names(flags, &mut names);
    }
    names.iter().any(|name| {
        matches!(
            *name,
            "EXTR_SKIP" | "EXTR_PREFIX_ALL" | "EXTR_PREFIX_SAME" | "EXTR_PREFIX_INVALID"
        )
    }) && !names.contains(&"EXTR_OVERWRITE")
}

fn collect_flag_names<'e>(expr: &'e Expr, out: &mut Vec<&'e str>) {
    match &unwrap_parens(expr).kind {
        ExprKind::Binary(b) if b.op == php_ast::ast::BinaryOp::BitwiseOr => {
            collect_flag_names(&b.left, out);
            collect_flag_names(&b.right, out);
        }
        kind => {
            if let Some(name) = kind.name_bare() {
                out.push(name.trim_start_matches('\\'));
            }
        }
    }
}
