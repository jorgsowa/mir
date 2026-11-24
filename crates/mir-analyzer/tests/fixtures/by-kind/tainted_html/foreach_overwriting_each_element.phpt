===description===
A foreach body storing a value back into every element it visits, `$a[$k] = (int) $v`, leaves
the array holding only what it stored. Not when an iteration can be skipped, the body writes
the array elsewhere, or for the keys.
===config===
<mir>
  <issueHandlers>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedArgument errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function overwritten(): void {
    $a = (array) $_GET['ids'];
    foreach ($a as $k => $v) {
        $a[$k] = (int) $v;
    }
    echo implode(',', $a);
    echo implode(',', array_keys($a));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function skipped(): void {
    $a = (array) $_GET['ids'];
    foreach ($a as $k => $v) {
        if ($v === '') {
            continue;
        }
        $a[$k] = (int) $v;
    }
    echo implode(',', $a);
//  ^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function appended(): void {
    $a = (array) $_GET['ids'];
    foreach ($a as $k => $v) {
        $a[$k] = (int) $v;
        $a[] = $v;
    }
    echo implode(',', $a);
//  ^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
