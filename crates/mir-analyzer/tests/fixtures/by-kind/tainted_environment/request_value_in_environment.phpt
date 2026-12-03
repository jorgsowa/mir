===description===
Request data written to the process environment lets the client switch the app's
environment or debug mode (`APP_ENV`, `APP_DEBUG`) or set `LD_PRELOAD` for the next
program it runs: `putenv()` and entries of `$_ENV` and `$_SERVER`. Entries the
client already controls, such as `$_SERVER['REQUEST_URI']`, and CGI variables describing
the request, such as `SCRIPT_FILENAME` or `HTTPS`, aren't reported.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function selectEnvironment(): void {
    putenv('APP_ENV=' . $_GET['env']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedEnvironment: Tainted environment or PHP setting — the client can switch the app's environment, inject LD_PRELOAD or change PHP's configuration
}

function debugFromQuery(): void {
    $_SERVER['APP_DEBUG'] = $_GET['debug'];
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedEnvironment: Tainted environment or PHP setting — the client can switch the app's environment, inject LD_PRELOAD or change PHP's configuration
    $_ENV['APP_DEBUG'] = $_GET['debug'];
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedEnvironment: Tainted environment or PHP setting — the client can switch the app's environment, inject LD_PRELOAD or change PHP's configuration
}

function normalizedRequestUri(): void {
    $_SERVER['REQUEST_URI'] = $_SERVER['HTTP_X_ORIGINAL_URL'];
}

function loadedNames(): void {
    $_SERVER['SYMFONY_DOTENV_VARS'] = implode(',', array_keys($_SERVER));
}

function cgiScriptFromPathInfo(): void {
    $_SERVER['SCRIPT_FILENAME'] = $_SERVER['PATH_TRANSLATED'];
    $_SERVER['HTTPS'] = $_SERVER['HTTP_X_FORWARDED_PROTO'] === 'https' ? 'on' : 'off';
}

function configured(string $env): void {
    putenv('APP_ENV=' . $env);
    $_SERVER['APP_ENV'] = 'prod';
}

function numericStillSwitchesDebug(): void {
    $_SERVER['APP_DEBUG'] = (int) $_GET['debug'];
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedEnvironment: Tainted environment or PHP setting — the client can switch the app's environment, inject LD_PRELOAD or change PHP's configuration
}
