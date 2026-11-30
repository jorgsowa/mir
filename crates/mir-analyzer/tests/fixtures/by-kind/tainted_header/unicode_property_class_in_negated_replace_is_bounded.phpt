===description===
`preg_replace('/[^\p{N}\p{L}._-]/u', '_', $s)` keeps only letters, digits, `.`, `_` and `-`, so
no line break survives into a header. A class the replacement can't bound still reports.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function download(string $f): void {
    $name = preg_replace('/[^\p{N}\p{L}._-]/u', '_', $f);
    header('Content-Disposition: attachment; filename="' . $name . '"');
}

function lowercase(string $f): void {
    $name = preg_replace('/[^\p{Ll}._-]/u', '_', $f);
    header('Content-Disposition: attachment; filename="' . $name . '"');
}

function unbounded(string $f): void {
    $name = preg_replace('/[^\p{Sm}]/u', '_', $f);
    header('Content-Disposition: attachment; filename="' . $name . '"');
}

download($_GET['f']);
lowercase($_GET['f']);
unbounded($_GET['f']);
//<^^^^^^^^^^^^^^^^^^^^^ TaintedHeader: Tainted HTTP header — possible header injection or open redirect
