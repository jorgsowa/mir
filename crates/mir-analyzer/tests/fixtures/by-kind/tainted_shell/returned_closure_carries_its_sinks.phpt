===description===
A closure returned by a function or method declared to return one keeps the sinks its parameters reach.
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
class Runner {
    public function make(): \Closure { return function (string $cmd): void { system($cmd); }; }
    public static function makeStatic(): callable { return fn ($cmd) => system($cmd); }
    public function makeSafe(): \Closure { return function (string $cmd): void { system(escapeshellarg($cmd)); }; }
}
function make_runner(): \Closure { return function (string $cmd): void { system($cmd); }; }

$a = (new Runner())->make();
$a($_GET['a']);
//<^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
$b = Runner::makeStatic();
$b($_GET['b']);
//<^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
$c = make_runner();
$c($_GET['c']);
//<^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
$d = (new Runner())->makeSafe();
$d($_GET['d']);
$c('ls');
