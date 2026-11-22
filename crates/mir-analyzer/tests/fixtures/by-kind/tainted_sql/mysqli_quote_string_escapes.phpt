===description===
PHP 8.6's `mysqli::quote_string()` and `mysqli_quote_string()` escape and quote a value for SQL,
like `real_escape_string()`; the result is still unsafe for HTML.
===config===
<mir>
  <phpVersion>8.6</phpVersion>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function quoted(mysqli $db): void {
    mysqli_query($db, 'SELECT * FROM users WHERE name = ' . $db->quote_string($_GET['name']));
    mysqli_query($db, 'SELECT * FROM users WHERE name = ' . mysqli_quote_string($db, $_GET['name']));
    echo $db->quote_string($_GET['name']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    mysqli_query($db, 'SELECT * FROM users WHERE name = ' . $_GET['name']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
}
