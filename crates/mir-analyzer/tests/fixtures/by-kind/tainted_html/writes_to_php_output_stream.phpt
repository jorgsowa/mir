===description===
What is written to a handle `fopen('php://output')` opened goes into the response like `echo`.
A handle on a file or on `php://stderr` doesn't.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
    <PossiblyInvalidArgument errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function output(): void {
    $out = fopen('php://output', 'w');
    fwrite($out, (string) $_GET['a']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    fputs($out, (string) $_GET['b']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    fwrite($out, 'fixed');
}

function elsewhere(): void {
    $log = fopen('/var/log/app.log', 'a');
    fwrite($log, (string) $_GET['a']);
    $err = fopen('php://stderr', 'w');
    fwrite($err, (string) $_GET['a']);
}
