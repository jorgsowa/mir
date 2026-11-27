===description===
A cookie value URL-encoded, base64-encoded, hashed or cast to `int` can't hold a separator.
Request data as the expiry or in the options array's `samesite` and `path` entries
isn't a cookie sink, nor is a cookie read back from `$_COOKIE` into a header-free echo.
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
function encoded(): void {
    setcookie('q', urlencode((string) $_GET['q']));
    setrawcookie('q', rawurlencode((string) $_GET['q']));
    setcookie('b', base64_encode((string) $_GET['b']));
    setcookie('h', hash('sha256', (string) $_GET['h']));
    setcookie('n', (string) (int) $_GET['n']);
}

function lookAlikes(): void {
    setcookie('id', 'v', (int) $_GET['expires']);
    setcookie('id', 'v', ['samesite' => (string) $_GET['s'], 'path' => (string) $_GET['p']]);
}
