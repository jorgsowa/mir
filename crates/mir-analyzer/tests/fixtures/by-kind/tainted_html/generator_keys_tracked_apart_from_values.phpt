===description===
A generator's keys carry only the taint of the keys it yields: an int-cast or
implicit key stays clean under a tainted value, while a tainted key, a key from
a tainted argument or a `yield from` of a tainted-key array is reported.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <UnusedForeachValue errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function intKeys(): iterable {
    yield (int) $_GET['id'] => $_GET['v'];
}

function implicitKeys(): Generator {
    yield $_GET['v'];
}

function taintedKeys() {
    yield $_GET['k'] => 1;
}

function keysFrom($key) {
    yield $key => 1;
}

function delegatedKeys() {
    yield from [$_GET['k'] => 1];
}

function intKeyIsClean() {
    foreach (intKeys() as $id => $v) {
        echo $id;
    }
}

function implicitKeyIsClean() {
    foreach (implicitKeys() as $i => $v) {
        echo $i;
    }
}

function valueStillTainted() {
    foreach (intKeys() as $id => $v) {
        echo $v;
//      ^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }
}

function taintedKey() {
    foreach (taintedKeys() as $k => $v) {
        echo $k;
//      ^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }
}

function keyFromArgument() {
    foreach (keysFrom($_GET['k']) as $k => $v) {
        echo $k;
//      ^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }
}

function delegatedKey() {
    foreach (delegatedKeys() as $k => $v) {
        echo $k;
//      ^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }
}
