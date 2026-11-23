===description===
A helper that returns its array arguments merged, also through a reference to a parameter or a
filter, keeps each argument's elements apart: a tainted `user-agent` option doesn't reach the
sink the `filename` option feeds. Branches for objects and strings, where an element stands for
the whole argument, don't lose that precision. A tainted `filename` or string argument still
reaches it.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function apply_filters($hook, $value, ...$args) { return $value; }
//       ^^^^^^^^^^^^^ MissingReturnType: Function apply_filters() has no return type annotation
//                     ^^^^^ MissingParamType: Parameter $hook of apply_filters() has no type annotation
//                     ^^^^^ UnusedParam: Parameter $hook is never used
//                            ^^^^^^ MissingParamType: Parameter $value of apply_filters() has no type annotation
//                                    ^^^^^^^^ UnusedParam: Parameter $args is never used
//                                       ^^^^^ MissingParamType: Parameter $args of apply_filters() has no type annotation
function parse_query_string($text, &$out) { parse_str($text, $out); }
//       ^^^^^^^^^^^^^^^^^^ MissingReturnType: Function parse_query_string() has no return type annotation
//                          ^^^^^ MissingParamType: Parameter $text of parse_query_string() has no type annotation
//                                  ^^^^ MissingParamType: Parameter $out of parse_query_string() has no type annotation
function parse_args($args, $defaults = array()) {
//       ^^^^^^^^^^ MissingReturnType: Function parse_args() has no return type annotation
//                  ^^^^^ MissingParamType: Parameter $args of parse_args() has no type annotation
//                         ^^^^^^^^^ MissingParamType: Parameter $defaults of parse_args() has no type annotation
    if (is_object($args)) {
        $parsed = get_object_vars($args);
    } elseif (is_array($args)) {
        $parsed =& $args;
    } else {
        parse_query_string($args, $parsed);
    }
    if (is_array($defaults) && $defaults) {
        return array_merge($defaults, $parsed);
    }
    return $parsed;
}
function download($url, $args = array()) {
//       ^^^^^^^^ MissingReturnType: Function download() has no return type annotation
//                ^^^^ MissingParamType: Parameter $url of download() has no type annotation
//                      ^^^^^ MissingParamType: Parameter $args of download() has no type annotation
    $options = parse_args($args, array('filename' => null, 'user-agent' => 'app'));
    $options = apply_filters('download_args', $options, $url);
    if ($options['filename']) {
        fopen($options['filename'], 'w');
    }
}
function requests(): void {
    download('https://example.com/', array('user-agent' => $_SERVER['HTTP_USER_AGENT']));
    download('https://example.com/', array('filename' => $_GET['f']));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
    download('https://example.com/', 'filename=' . $_GET['f']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
}
