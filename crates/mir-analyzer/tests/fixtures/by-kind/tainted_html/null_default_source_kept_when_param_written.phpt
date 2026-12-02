===description===
A null-default write rules out its source only while no other write could have left the parameter null.
===config===
<mir>
  <issueHandlers>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedReturnStatement errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function w(?string $x = null): string {
    if (rand(0, 1)) {
        $x = null;
    }
    $x ??= $_SERVER['REQUEST_URI'];
    return $x;
}
function v(?string $x = null): string {
    if (null === $x) {
        $x = $_SERVER['REQUEST_URI'];
    }
    $x = $x . $_GET['a'];
    return $x;
}
function u(?string $x = null): string {
    if ($x === null || $x === 'a') {
        $x = $_SERVER['REQUEST_URI'];
    }
    return $x;
}
function f(): void {
    echo w('static');
//  ^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo v('static');
//  ^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo u('static');
//  ^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
