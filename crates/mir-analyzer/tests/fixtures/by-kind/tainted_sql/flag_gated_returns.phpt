===description===
A value a function returns raw only while a bool parameter has one value doesn't reach callers
that pass, or default to, the other.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function quoteName(string $name, bool $quote = true): string {
    if ($name === '' || $name === '*') {
        return $name;
    }
    if (!$quote) {
        return $name;
    }
    return '`' . str_replace('`', '``', $name) . '`';
}
function quoteDefault(string $name): string {
    return quoteName($name);
}
function flags(mysqli $db, bool $unknown): void {
    $raw = false;
    mysqli_query($db, 'SELECT * FROM ' . quoteName($_GET['t']));
    mysqli_query($db, 'SELECT * FROM ' . quoteName($_GET['t'], true));
    mysqli_query($db, 'SELECT * FROM ' . quoteDefault($_GET['t']));
    mysqli_query($db, 'SELECT * FROM ' . quoteName($_GET['t'], false));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    mysqli_query($db, 'SELECT * FROM ' . quoteName($_GET['t'], $raw));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    mysqli_query($db, 'SELECT * FROM ' . quoteName($_GET['t'], $unknown));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
}
