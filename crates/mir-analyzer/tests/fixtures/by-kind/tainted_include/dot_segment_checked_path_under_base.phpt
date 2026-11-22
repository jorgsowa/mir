===description===
A path checked to hold no `..` can't climb out of a directory it is appended to:
`str_contains()`, `strpos() !== false`, or `..` among the segments of `explode('/', ...)`
rejected first. The check doesn't make the value safe on its own: an absolute path such
as `/etc/passwd` has no `..`, so a path without a literal base directory is still reported.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <UnresolvableInclude errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function page(): void {
    $page = (string) $_GET['page'];
    if (str_contains($page, '..')) {
        exit;
    }
    include "pages/$page.php";
}

function download(): string {
    $file = (string) $_GET['file'];
    if (strpos($file, '..') !== false) {
        throw new RuntimeException('Invalid path');
    }
    return (string) file_get_contents('/srv/downloads/' . $file);
}

function segments(): string {
    $path = (string) $_GET['path'];
    if (array_intersect(explode('/', $path), ['.', '..'])) {
        throw new RuntimeException('Invalid path');
    }
    return (string) file_get_contents(__DIR__ . '/files/' . $path);
}

function absolute(): string {
    $file = (string) $_GET['file'];
    if (str_contains($file, '..')) {
        exit;
    }
    return (string) file_get_contents($file);
//                  ^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
}

function unchecked(): void {
    include 'pages/' . $_GET['page'] . '.php';
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedInclude: Tainted include path — possible file inclusion
}
