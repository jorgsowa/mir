===description===
A callee returning a parameter's array, merged or whole, returns the argument's key names, not
its values: tainted values under literal keys leave `array_keys()` clean. Keys a caller passes
in, or a string parsed into keys, still report.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedReturnStatement errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function parse_args($args, $defaults = []) {
    if (is_array($args)) {
        $parsed =& $args;
    } else {
        parse_str((string) $args, $parsed);
    }
    if (is_array($defaults) && $defaults) {
        return array_merge($defaults, $parsed);
    }
    return $parsed;
}

function host(): string {
    return 'http://' . $_SERVER['HTTP_HOST'];
}

function literal_keys(mysqli $db): void {
    $options = parse_args([], ['siteurl' => host(), 'home' => 'x']);
    $db->query("SELECT 1 WHERE n IN ('" . implode("', '", array_keys($options)) . "')");
}

function client_keys(mysqli $db): void {
    $options = parse_args($_GET['q'], ['home' => 'x']);
    $db->query("SELECT 1 WHERE n IN ('" . implode("', '", array_keys($options)) . "')");
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
}

function client_array_keys(mysqli $db): void {
    $options = parse_args((array) $_POST['o'], ['home' => 'x']);
    $db->query("SELECT 1 WHERE n IN ('" . implode("', '", array_keys($options)) . "')");
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
}
