===description===
`array_diff()`, `array_intersect()` and their variants return elements of their first array,
so only its taint reaches the result.
===config===
<mir>
  <issueHandlers>
    <MixedMethodCall errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <MixedArgument errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function compare(array $known): void {
    echo implode(',', array_diff($known, (array) $_GET['ids']));
    echo implode(',', array_intersect(['a', 'b'], (array) $_GET['ids']));
    echo implode(',', array_diff((array) $_GET['ids'], $known));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
