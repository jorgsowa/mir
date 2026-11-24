===description===
WordPress escaping and sanitizing functions remove the kinds their output can't carry, whatever
their bodies do: `esc_html()`, `esc_attr()`, `esc_textarea()`, `esc_js()` and `wp_kses*()` remove
HTML; `esc_url()` HTML and line breaks; `esc_url_raw()` only line breaks; `sanitize_key()` and
`sanitize_file_name()` leave identifiers safe for everything but callables; `esc_sql()` removes
SQL. Only the first argument flows into the result.
===config===
<mir>
  <frameworks>
    <framework name="wordpress"/>
  </frameworks>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function apply_filters(string $hook, string $value, string ...$args): string { return $value . implode("", $args); }
function esc_html(string $text): string { return apply_filters('esc_html', $text, $text); }
function esc_attr(string $text): string { return apply_filters('attribute_escape', $text, $text); }
function esc_textarea(string $text): string { return apply_filters('esc_textarea', $text, $text); }
function esc_js(string $text): string { return apply_filters('js_escape', $text, $text); }
function wp_kses_post(string $data): string { return $data; }
function esc_url(string $url, ?array $protocols = null, string $_context = 'display'): string { return apply_filters('clean_url', $url, $url, $_context); }
function esc_url_raw(string $url, ?array $protocols = null): string { return esc_url($url, $protocols, 'db'); }
function sanitize_key(string $key): string { return apply_filters('sanitize_key', $key, $key); }
function sanitize_file_name(string $filename): string { return $filename; }
function esc_sql(string $data): string { return $data; }

function render(\PDO $pdo): void {
    $in = $_GET['in'];
    echo esc_html($in);
    echo esc_attr($in);
    echo esc_textarea($in);
    echo esc_js($in);
    echo wp_kses_post($in);
    echo esc_url($in);
    header('X-Name: ' . esc_url_raw($in));
    header('X-Name: ' . esc_html($in));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHeader: Tainted HTTP header — possible header injection or open redirect
    echo esc_url_raw($in);
//  ^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo implode(',', array_map('esc_html', [$in]));
    echo sanitize_key($in);
    $pdo->query("SELECT * FROM t WHERE k = '" . sanitize_key($in) . "'");
    $pdo->query("SELECT * FROM t WHERE k = '" . esc_sql($in) . "'");
    $pdo->query("SELECT * FROM t WHERE k = '" . esc_html($in) . "'");
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    readfile('/uploads/' . sanitize_file_name($in));
    call_user_func(sanitize_key($in));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
}
