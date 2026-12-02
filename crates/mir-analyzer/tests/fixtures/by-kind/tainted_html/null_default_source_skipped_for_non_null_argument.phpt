===description===
A parameter that `??=` or an `if (null === $x)` branch fills from a source returns it only when the argument is null or omitted.
===config===
<mir>
  <issueHandlers>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedReturnStatement errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function a(?string $x = null): string {
    $x ??= $_SERVER['REQUEST_URI'];
    return $x;
}
function b(?string $x = null): string {
    if (null === $x) {
        $x = $_SERVER['REQUEST_URI'];
    }
    return $x;
}
function c($x = null) {
    if (is_null($x)) {
        $x = $_GET['u'];
    }
    return $x;
}
function d(?string $x = null): string {
    if ($x === null) {
        return $_SERVER['REQUEST_URI'];
    }
    return $x;
}
function f(string $s): void {
    echo a('static');
    echo b('static');
    echo c('static');
    echo d('static');
    echo a($s);
    echo b($s);
}
function g(?string $s): void {
    echo a();
//  ^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo b();
//  ^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo c();
//  ^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo d();
//  ^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo b($s);
//  ^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
