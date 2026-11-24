===description===
A quote-escaping function's result, or a variable assigned one, placed in SQL text right after
`=`, `(`, `,`, a comparison or a keyword such as `LIMIT`, without an opening quote, escapes
nothing: `1 OR 1=1` has no quote to escape. Not reported between quotes, for values that aren't
request data, or for text that doesn't read as SQL.
===config===
<mir>
  <frameworks>
    <framework name="wordpress"/>
  </frameworks>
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
function unquoted(mysqli $db): void {
    $id = mysqli_real_escape_string($db, $_POST['id']);
    $query = "SELECT first_name FROM users WHERE user_id = $id;";
//                                                         ^^^ UnquotedSqlEscape: Quote-escaped request data placed in SQL outside quotes — escaping quotes doesn't stop injection there
    mysqli_query($db, 'SELECT * FROM t WHERE id = ' . addslashes($_GET['id']));
//                                                    ^^^^^^^^^^^^^^^^^^^^^^^ UnquotedSqlEscape: Quote-escaped request data placed in SQL outside quotes — escaping quotes doesn't stop injection there
    $limit = $db->real_escape_string($_GET['n']);
    mysqli_query($db, "SELECT * FROM t ORDER BY id LIMIT " . $limit);
//                                                           ^^^^^^ UnquotedSqlEscape: Quote-escaped request data placed in SQL outside quotes — escaping quotes doesn't stop injection there
    mysqli_query($db, "SELECT * FROM t WHERE id IN (" . $limit . ")");
//                                                      ^^^^^^ UnquotedSqlEscape: Quote-escaped request data placed in SQL outside quotes — escaping quotes doesn't stop injection there
}

function appended(string $sql): string {
    $sql .= " AND post_author = " . esc_sql($_GET['author']);
//                                  ^^^^^^^^^^^^^^^^^^^^^^^^ UnquotedSqlEscape: Quote-escaped request data placed in SQL outside quotes — escaping quotes doesn't stop injection there
    return $sql;
}

function esc_sql(string $data): string {
    return addslashes($data);
}

function quoted(mysqli $db): void {
    $id = mysqli_real_escape_string($db, $_POST['id']);
    mysqli_query($db, "SELECT * FROM users WHERE user_id = '$id'");
    mysqli_query($db, 'SELECT * FROM t WHERE name = "' . addslashes($_GET['n']) . '"');
    mysqli_query($db, "SELECT * FROM t WHERE name LIKE '%" . $id . "%'");
}

function notRequestData(mysqli $db): void {
    $t = mysqli_real_escape_string($db, 'users');
    mysqli_query($db, "SELECT * FROM t WHERE id = " . $t);
    $n = (int) addslashes($_GET['n']);
    mysqli_query($db, "SELECT * FROM t LIMIT " . $n);
}

function notSql(): string {
    return 'var name = ' . addslashes($_GET['name']) . ';';
}
