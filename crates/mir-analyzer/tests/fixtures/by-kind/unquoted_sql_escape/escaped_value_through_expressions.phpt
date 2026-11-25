===description===
Quote escaping is tracked as taint, not by how a variable was assigned: an escaped value keeps
its "unsafe outside quotes" taint through a ternary, a concatenation, an array element, a
function of the program's own that returns it, and a `sprintf()` `%s`. Escapers that add the
quotes themselves (`pg_escape_literal()`, `PDO::quote()`) and integer casts clear it.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function esc(mysqli $db, string $value): string {
    return mysqli_real_escape_string($db, $value);
}

function ternary(mysqli $db, bool $ok): void {
    $id = $ok ? mysqli_real_escape_string($db, $_POST['id']) : '';
    mysqli_query($db, "SELECT * FROM t WHERE id = $id");
//                                                ^^^ UnquotedSqlEscape: Quote-escaped request data placed in SQL outside quotes — escaping quotes doesn't stop injection there
}

function concatenated(mysqli $db): void {
    $id = addslashes($_GET['id']) . '';
    mysqli_query($db, "SELECT * FROM t WHERE id = $id");
//                                                ^^^ UnquotedSqlEscape: Quote-escaped request data placed in SQL outside quotes — escaping quotes doesn't stop injection there
}

function element(mysqli $db): void {
    $p = ['id' => addslashes($_GET['id'])];
    mysqli_query($db, 'SELECT * FROM t WHERE id = ' . $p['id']);
//                                                    ^^^^^^^^ UnquotedSqlEscape: Quote-escaped request data placed in SQL outside quotes — escaping quotes doesn't stop injection there
}

function wrapper(mysqli $db): void {
    $id = esc($db, $_GET['id']);
    mysqli_query($db, "SELECT * FROM t WHERE id = $id");
//                                                ^^^ UnquotedSqlEscape: Quote-escaped request data placed in SQL outside quotes — escaping quotes doesn't stop injection there
    mysqli_query($db, "SELECT * FROM t WHERE name = '$id'");
}

function formatted(mysqli $db): void {
    $id = addslashes($_GET['id']);
    mysqli_query($db, sprintf('SELECT * FROM t WHERE id = %s', $id));
//                                                             ^^^ UnquotedSqlEscape: Quote-escaped request data placed in SQL outside quotes — escaping quotes doesn't stop injection there
    mysqli_query($db, sprintf("SELECT * FROM t WHERE name = '%s'", $id));
    mysqli_query($db, sprintf('SELECT * FROM t WHERE id = %d', $id));
}

function quotesAdded(PDO $pdo, \PgSql\Connection $pg): void {
    $name = pg_escape_literal($pg, $_GET['name']);
    pg_query($pg, "SELECT * FROM t WHERE name = $name");
    $pdo->query('SELECT * FROM t WHERE name = ' . $pdo->quote($_GET['name']));
    $n = (int) addslashes($_GET['n']);
    $pdo->query("SELECT * FROM t LIMIT $n");
}

function raw(mysqli $db, bool $ok): void {
    $id = $ok ? $_GET['id'] : addslashes($_GET['id']);
    mysqli_query($db, "SELECT * FROM t WHERE id = $id");
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
}
