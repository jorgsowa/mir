===description===
A by-ref callee that overwrites a key of its argument on some paths only leaves the argument's
own element there on the others, also through a nested by-ref call. A key overwritten on every
path holds only what was written.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function resetSometimes(&$query): void {
    if ($query['field'] !== 'id') {
        $query['terms'] = [];
    }
}

function resetEarlyReturn(&$query): void {
    if ($query['field'] === 'id') {
        return;
    }
    $query['terms'] = [];
}

function resetAlways(&$query): void {
    $query['terms'] = [];
}

function clean(&$query): void {
    $query['terms'] = array_unique((array) $query['terms']);
    resetEarlyReturn($query);
}

function sometimes(): void {
    $c = (array) $_POST['c'];
    resetSometimes($c);
    echo implode(',', $c['terms']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function earlyReturn(): void {
    $c = (array) $_POST['c'];
    resetEarlyReturn($c);
    echo implode(',', $c['terms']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function nested(): void {
    $c = (array) $_POST['c'];
    clean($c);
    echo implode(',', $c['terms']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function always(): void {
    $c = (array) $_POST['c'];
    resetAlways($c);
    echo implode(',', $c['terms']);
}
