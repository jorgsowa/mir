===description===
WordPress `add_query_arg()` and `remove_query_arg()` change the request URI only when no URL
argument is given (or it is `false`); with one, the result carries just the arguments' taint.
===config===
<mir>
  <frameworks>
    <framework name="wordpress"/>
  </frameworks>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function add_query_arg(mixed ...$args): string {
    if (is_array($args[0])) {
        $uri = count($args) < 2 || false === $args[1] ? $_SERVER['REQUEST_URI'] : $args[1];
    } else {
        $uri = count($args) < 3 || false === $args[2] ? $_SERVER['REQUEST_URI'] : $args[2];
    }
    return $uri . '?' . http_build_query(is_array($args[0]) ? $args[0] : [$args[0] => $args[1]]);
}

function remove_query_arg(string|array $key, string|false $query = false): string {
    $uri = false === $query ? $_SERVER['REQUEST_URI'] : $query;
    return $uri . (is_array($key) ? '' : '');
}

function links(string $page): void {
    echo add_query_arg('paged', '2', 'https://example.com/list');
    echo add_query_arg(['paged' => 2], 'https://example.com/list');
    $args = ['paged' => 2];
    echo add_query_arg($args, $page);
    echo remove_query_arg('paged', 'https://example.com/list');
    echo add_query_arg('paged', '2');
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo add_query_arg(['paged' => 2]);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo add_query_arg('paged', '2', false);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo remove_query_arg('paged');
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo add_query_arg('q', $_GET['q'], 'https://example.com/search');
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
