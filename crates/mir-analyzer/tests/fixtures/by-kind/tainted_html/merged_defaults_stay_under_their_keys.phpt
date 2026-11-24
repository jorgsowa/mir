===description===
A helper that merges its array arguments, with `array_merge()` or `+`, or returns one unchanged,
keeps each element under its key: a tainted default or option doesn't reach a key it isn't under.
An argument stored whole as an element, iterated, or read by a computed key still carries all of
its taint.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedReturnStatement errorLevel="suppress"/>
    <MixedInferredReturnType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function parse_args($args, $defaults = array()) {
    if (is_array($args)) {
        $parsed =& $args;
    } else {
        parse_str($args, $parsed);
    }
    return array_merge($defaults, $parsed);
}
function with_defaults($args) { return $args + array('class' => 'x'); }
function same($args) { return $args; }
function wrap($args) { return array('inner' => $args); }
function first($rows) { foreach ($rows as $row) { return $row; } return array(); }
function pick($args, $key) { return $args[$key]; }
//                                        ^^^^ MixedArrayOffset: Mixed type used as array offset
function links($args = '') {
    $defaults = array('base' => $_SERVER['REQUEST_URI'], 'before' => '');
    $args = parse_args($args, $defaults);
    return '<a href="' . htmlspecialchars($args['base']) . '">' . $args['before'] . '</a>';
}
function pages(): void {
    echo links(array('base' => $_GET['base']));
    echo links(array('before' => $_GET['before']));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
function options(): void {
    $options = with_defaults(array('id' => $_GET['id']));
    echo $options['class'];
    echo $options['id'];
//  ^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    $same = same(array('id' => $_GET['id'], 'class' => 'x'));
    echo $same['class'];
    echo $same['id'];
//  ^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
function nested(): void {
    $wrapped = wrap(array('inner' => 'x', 'id' => $_GET['id']));
    echo implode(',', $wrapped['inner']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    $row = first(array(array('id' => $_GET['id'])));
    echo $row['id'];
//  ^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    $picked = pick(array('row' => array('id' => $_GET['id'])), 'row');
    echo $picked['id'];
//  ^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
