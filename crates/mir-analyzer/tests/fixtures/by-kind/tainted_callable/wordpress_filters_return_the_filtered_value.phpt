===description===
WordPress `apply_filters()` returns the value its callbacks filtered, so only that argument's
taint reaches the result; the hook's other arguments are context passed to the callbacks.
===config===
<mir>
  <frameworks>
    <framework name="wordpress"/>
  </frameworks>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedMethodCall errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function apply_filters(string $hook_name, mixed $value, mixed ...$args): mixed {
    return call_user_func_array('strval', [$value, ...$args]);
}

function filesystem(array $args): object {
    $method = apply_filters('filesystem_method', 'direct', $args);
    $class = 'WP_Filesystem_' . $method;
    return new $class($args);
}

function transport(array $args): object {
    $class = apply_filters('transport_class', $args['class'] ?? 'Curl');
    return new $class();
}

filesystem($_POST);
transport($_POST);
//<^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
