===description===
A helper that sets a cookie from its parameter is reported where a caller passes request
data, and a helper returning request data taints the cookie its caller sets.
`@taint-sink cookie` parameters are reported the same way.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function remember(string $value): void {
    setcookie('remember', $value);
}

function requestedTheme(): string {
    return (string) $_GET['theme'];
}

/** @taint-sink cookie $value */
function store(string $value): void {}

function passed(): void {
    remember((string) $_GET['v']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCookie: Tainted cookie — possible cookie injection
}

function returned(): void {
    setcookie('theme', requestedTheme());
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCookie: Tainted cookie — possible cookie injection
}

function tagged(): void {
    store((string) $_GET['v']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCookie: Tainted cookie — possible cookie injection
}

function passedLiteral(): void {
    remember('yes');
}
