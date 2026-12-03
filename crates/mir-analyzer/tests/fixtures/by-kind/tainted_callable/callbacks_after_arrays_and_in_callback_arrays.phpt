===description===
Callbacks passed after a variable number of arrays (`array_udiff()`, `array_uintersect_uassoc()`,
`array_diff_ukey()`), the callbacks of `preg_replace_callback_array()` and
`Closure::fromCallable()` all run whatever function the request names. The patterns of
`preg_replace_callback_array()` are regex sinks. Literal callbacks and patterns aren't reported.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function trailing(array $a, array $b): void {
    array_udiff($a, $b, $_GET['cmp']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
    array_uintersect_uassoc($a, $b, 'strcmp', $_GET['cmp']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
    array_diff_ukey($a, $b, $_GET['cmp']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
    array_udiff($a, $b, 'strcmp');
}

function callback_array(string $s): void {
    preg_replace_callback_array(['/a/' => $_GET['cb']], $s);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
    preg_replace_callback_array([(string) $_GET['re'] => 'strtoupper'], $s);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedRegex: Tainted regular expression — possible ReDoS or regex injection
    preg_replace_callback_array($_GET['map'], $s);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
    preg_replace_callback_array(['/a/' => 'strtoupper'], $s);
}

function from_callable(): void {
    $f = Closure::fromCallable($_GET['fn']);
//       ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
    $g = Closure::fromCallable('strtoupper');
}
