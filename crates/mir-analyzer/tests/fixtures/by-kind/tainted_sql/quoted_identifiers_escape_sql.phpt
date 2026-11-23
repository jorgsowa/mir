===description===
Wrapping a name in backticks or double quotes after doubling or escaping each of those quotes
makes a safe SQL identifier; doubling single quotes doesn't (MySQL reads `\'` as an escape),
and neither does a replacement that drops the quote.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <PossiblyInvalidOperand errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function backquote(string $name, string $mode = 'NONE'): string {
    $quote = '`';
    $escape = '`';
    if ($mode === 'MSSQL') {
        $quote = '"';
        $escape = '\\';
    }
    return $quote . str_replace($quote, $escape . $quote, $name) . $quote;
}
function identifiers(mysqli $db): void {
    mysqli_query($db, 'SELECT * FROM ' . backquote($_GET['table']));
    mysqli_query($db, 'SELECT * FROM ' . '`' . str_replace('`', '``', $_GET['table']) . '`');
    mysqli_query($db, 'SELECT * FROM "' . str_replace('"', '""', $_GET['table']) . '"');
    mysqli_query($db, "SELECT * FROM t WHERE a = '" . str_replace("'", "''", $_GET['a']) . "'");
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    mysqli_query($db, 'SELECT * FROM ' . '`' . str_replace('`', '', $_GET['table']) . '"');
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    mysqli_query($db, 'SELECT * FROM ' . '`' . str_replace('"', '""', $_GET['table']) . '`');
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    mysqli_query($db, $_GET['db'] . '.`' . str_replace('`', '``', $_GET['table']) . '`');
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    echo backquote($_GET['table']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
