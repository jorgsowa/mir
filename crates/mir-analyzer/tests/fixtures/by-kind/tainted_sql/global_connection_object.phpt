===description===
A global that every write in the program sets to a `new` object of one class has
that class wherever it is read: in a function through `global`, and at file scope
in a script that includes the setup. Its sinks are checked there.
===config===
<mir>
  <issueHandlers>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <UndefinedVariable errorLevel="suppress"/>
    <PossiblyNullMethodCall errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file:setup.php===
<?php
function connect(): void {
    global $sqlite;
    if (!isset($sqlite)) {
        $sqlite = new SQLite3('app.db');
    }
}
function boot(): void {
    $GLOBALS['pdo'] = new PDO('sqlite:app.db');
}
===file:page.php===
<?php
require_once 'setup.php';
connect();
$sqlite->query('SELECT * FROM users WHERE id = ' . $_GET['id']);
//<^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection

function search(): void {
    global $sqlite, $pdo;
    $sqlite->query("SELECT * FROM users WHERE name = '" . $_GET['name'] . "'");
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    $pdo->exec('DELETE FROM users WHERE id = ' . $_POST['id']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
}
