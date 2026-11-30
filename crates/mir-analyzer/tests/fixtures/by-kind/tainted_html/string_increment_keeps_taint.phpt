===description===
`++`/`--` on a string keeps it a string, so its taint stays.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingClosureParamType errorLevel="suppress"/>
    <MissingClosureReturnType errorLevel="suppress"/>
    <UnusedClosureParam errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
$s = $_GET['a'];
$s++;
echo $s;
//<^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
$t = (string) $_GET['b'];
--$t;
echo $t;
//<^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
$n = (int) $_GET['c'];
$n++;
echo $n;
function step(string $v) {
    $v++;
    return $v;
}
echo step($_GET['d']);
//<^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
