===description===
`UntracedTaint` is opt-in: without `--audit taint-coverage` or an
`<issueHandlers>` entry giving it a level, nothing is reported.
===config===
<mir>
  <issueHandlers>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingPropertyType errorLevel="suppress"/>
    <MixedMethodCall errorLevel="suppress"/>
    <MixedFunctionCall errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function run_query($db): void {
    $db->query('SELECT * FROM posts WHERE id = ' . $_GET['id']);
}
