===description===
A closure held under a literal key of an array keeps its sinks when called through that key.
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
  </issueHandlers>
</mir>
===file===
<?php
$handlers = [
    'raw' => function (string $v): void { echo $v; },
    'safe' => function (string $v): void { echo htmlspecialchars($v); },
];
$handlers['raw']($_GET['a']);
//<^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
$handlers['safe']($_GET['b']);
$handlers = [];
