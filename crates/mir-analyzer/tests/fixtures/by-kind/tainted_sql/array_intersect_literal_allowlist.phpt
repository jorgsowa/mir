===description===
`array_intersect()` keeps only values equal to a value of each other array, so intersecting with
an array of literals is an allowlist, also through a summary. Two request arrays, or
`array_intersect_key()`, which compares keys, still leave the values tainted.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function searchColumns(mysqli $db, array $qv): void {
    $columns = array_intersect($qv['columns'], array('ID', 'user_login'));
    foreach ($columns as $column) {
        $db->query("SELECT $column FROM users");
    }
}

function queries(mysqli $db): void {
    searchColumns($db, $_GET);
    $allowed = ['name', 'date'];
    foreach (array_intersect((array) $_GET['sort'], $allowed) as $sort) {
        $db->query("SELECT * FROM t ORDER BY $sort");
    }
    foreach (array_intersect((array) $_GET['sort'], (array) $_GET['other']) as $sort) {
        $db->query("SELECT * FROM t ORDER BY $sort");
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    }
    foreach (array_intersect_key((array) $_GET['sort'], ['name' => 1]) as $sort) {
        $db->query("SELECT * FROM t ORDER BY $sort");
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    }
}
