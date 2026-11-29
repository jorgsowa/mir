===description===
An arrow function's parameters reach the sinks in its body wherever it is called from.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingClosureParamType errorLevel="suppress"/>
    <MissingClosureReturnType errorLevel="suppress"/>
    <UnusedClosureParam errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
$run = fn ($cmd) => system($cmd);
$run($_GET['a']);
//<^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
$run('ls');

array_map(fn ($cmd) => system($cmd), [$_GET['b']]);
//<^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
array_map(fn ($cmd) => system(escapeshellarg($cmd)), [$_GET['c']]);

function run_all(array $cmds): void {
    array_map(fn ($cmd) => system($cmd), $cmds);
}
run_all([$_GET['d']]);
//<^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
