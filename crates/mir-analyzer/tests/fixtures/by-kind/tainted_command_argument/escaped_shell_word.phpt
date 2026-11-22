===description===
`escapeshellarg()` keeps a value one word of a shell command, but a word starting
with `-` still passes an option, such as `-X/var/www/shell.php` to `sendmail`.
Not reported after `--`, when attached to an option, as the program name, or for a
value checked not to start with `-`.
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
function sendmail(): void {
    exec('/usr/sbin/sendmail -t ' . escapeshellarg((string) $_GET['to']));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCommandArgument: Tainted command argument can start with '-' — possible argument injection
}

function grep(): void {
    shell_exec('grep -r ' . escapeshellarg((string) $_GET['q']) . ' /srv/docs');
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCommandArgument: Tainted command argument can start with '-' — possible argument injection
}

function separated(): void {
    exec('/usr/sbin/sendmail -t -- ' . escapeshellarg((string) $_GET['to']));
}

function attached(): void {
    exec('git log --author=' . escapeshellarg((string) $_GET['who']));
}

function program(): void {
    exec(escapeshellarg((string) $_GET['bin']) . ' --version');
}

function rejected(): void {
    $to = (string) $_GET['to'];
    if (str_starts_with($to, '-')) {
        return;
    }
    exec('/usr/sbin/sendmail -t ' . escapeshellarg($to));
}
