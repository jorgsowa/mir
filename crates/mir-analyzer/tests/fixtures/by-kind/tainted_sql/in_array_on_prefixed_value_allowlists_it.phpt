===description===
`in_array('link_' . $p, $allowed, true)` fixes `$p` to the rest of an allowed value, so the
prefixed value is safe where the check passed.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function order(mysqli $db, string $orderby): void {
    $columns = [];
    foreach (explode(',', $orderby) as $p) {
        if (in_array('link_' . $p, ['link_id', 'link_name'], true)) {
            $columns[] = 'link_' . $p;
        }
    }
    $db->query('SELECT 1 ORDER BY ' . implode(',', $columns));
}

function unchecked(mysqli $db, string $orderby): void {
    $columns = [];
    foreach (explode(',', $orderby) as $p) {
        $columns[] = 'link_' . $p;
    }
    $db->query('SELECT 1 ORDER BY ' . implode(',', $columns));
}

order(new mysqli(), $_GET['o']);
unchecked(new mysqli(), $_GET['o']);
//<^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
