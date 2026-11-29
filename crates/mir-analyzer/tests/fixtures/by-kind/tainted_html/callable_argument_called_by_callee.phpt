===description===
A callee calling its callable parameter hands it the arguments it passes, and the callable's sinks report at the call.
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
function apply(callable $f, string $s): void { $f($s); }
function apply_twice(callable $f, string $s): void { apply($f, $s); }
function apply_escaped(callable $f, string $s): void { $f(htmlspecialchars($s)); }
function show(string $v): void { echo $v; }
class Printer { public function out(string $v): void { echo $v; } }

apply(function (string $v) { echo $v; }, $_GET['a']);
//<^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
apply_twice(function (string $v) { echo $v; }, $_GET['b']);
//<^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
apply('show', $_GET['c']);
//<^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
apply([new Printer(), 'out'], $_GET['d']);
//<^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
apply(fn ($v) => print($v), $_GET['e']);
//<^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS

apply_escaped(function (string $v) { echo $v; }, $_GET['f']);
apply(function (string $v) { echo htmlspecialchars($v); }, $_GET['g']);
apply(function (string $v) { echo $v; }, 'literal');
