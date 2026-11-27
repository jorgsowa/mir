===description===
A literal key proven falsy by `empty($a['k'])` or `!$a['k']` carries no payload, also when a
by-ref callee returns early on it before overwriting the key.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function emptyKey(): void {
    $q = $_GET;
    if (empty($q['t'])) {
        echo $q['t'];
    }
}

function notKey(): void {
    $q = ['t' => $_GET['t']];
    if (!$q['t']) {
        echo $q['t'];
    }
}

function nonEmptyKey(): void {
    $q = $_GET;
    if (!empty($q['t'])) {
        echo $q['t'];
//      ^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }
}

function otherKey(): void {
    $q = $_GET;
    if (empty($q['t'])) {
        echo $q['u'];
//      ^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }
}

function afterEmptyBranch(): void {
    $q = $_GET;
    if (empty($q['t'])) {
        $q['u'] = 1;
    }
    echo $q['t'];
//  ^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function resetUnlessEmpty(array &$q): void {
    if (empty($q['t'])) {
        return;
    }
    $q['t'] = 'x';
}

function callsReset(): void {
    $q = ['t' => $_GET['t']];
    resetUnlessEmpty($q);
    echo $q['t'];
}
