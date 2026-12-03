===description===
A helper that passes its parameter to `putenv()` is reported where a caller passes request
data, as is a helper's returned request data passed to `putenv()`. `@taint-sink environment`
parameters are reported the same way, and so is a helper's returned request data written to
`$_SERVER`.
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
function setEnvironment(string $name): void {
    putenv('APP_ENV=' . $name);
}

function requestedEnvironment(): string {
    return (string) $_GET['env'];
}

/** @taint-sink environment $value */
function configure(string $value): void {}

function passed(): void {
    setEnvironment((string) $_GET['env']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedEnvironment: Tainted environment or PHP setting — the client can switch the app's environment, inject LD_PRELOAD or change PHP's configuration
}

function returned(): void {
    putenv('APP_ENV=' . requestedEnvironment());
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedEnvironment: Tainted environment or PHP setting — the client can switch the app's environment, inject LD_PRELOAD or change PHP's configuration
    $_SERVER['APP_ENV'] = requestedEnvironment();
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedEnvironment: Tainted environment or PHP setting — the client can switch the app's environment, inject LD_PRELOAD or change PHP's configuration
}

function tagged(): void {
    configure((string) $_GET['env']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedEnvironment: Tainted environment or PHP setting — the client can switch the app's environment, inject LD_PRELOAD or change PHP's configuration
}

function passedLiteral(): void {
    setEnvironment('prod');
}
