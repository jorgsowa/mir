===description===
An escaped word that can start with `-` is found in a `sprintf()` command with a literal
format, and in a callee whose parameter the caller fills with request data (Symfony's
`FileBinaryMimeTypeGuesser`, CVE-2019-18888). A caller putting a literal prefix before
the value, or a `--` before the word, is safe.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function formatted(): void {
    passthru(sprintf('file -b --mime %s', escapeshellarg((string) $_GET['path'])));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCommandArgument: Tainted command argument can start with '-' — possible argument injection
}

function formattedAfterSeparator(): void {
    passthru(sprintf('file -b --mime -- %s', escapeshellarg((string) $_GET['path'])));
}

function guess(string $path): void {
    passthru('file -b --mime ' . escapeshellarg($path));
}

function guessSeparated(string $path): void {
    passthru('file -b --mime -- ' . escapeshellarg($path));
}

function callers(): void {
    guess((string) $_GET['path']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCommandArgument: Tainted command argument can start with '-' — possible argument injection
    guessSeparated((string) $_GET['path']);
    guess('./' . $_GET['path']);
}
