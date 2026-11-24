===description===
`@global wpdb $wpdb` types the global, so its methods are SQL sinks. `prepare()` reports a
tainted statement and binds its placeholder values, `insert()`, `update()`, `replace()` and
`delete()` take the table first and bind their values, and rows a query returns come from the
database rather than from the statement. `esc_sql()` and `_escape()` escape quotes only.
===config===
<mir>
  <frameworks>
    <framework name="wordpress"/>
  </frameworks>
  <issueHandlers>
    <MixedMethodCall errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingPropertyType errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
class wpdb {
    public $posts = 'wp_posts';
    public function prepare($query, ...$args) { return vsprintf($query, $args); }
    public function query($query) { return 0; }
    public function get_var($query = null, $x = 0, $y = 0) { return $query; }
    public function get_results($query = null, $output = 'OBJECT') { return [$query]; }
    public function insert($table, $data, $format = null) { return $this->query("INSERT INTO $table VALUES ('" . implode("','", $data) . "')"); }
    public function _escape($data) { return addslashes($data); }
}

function esc_sql($data) {
    global $wpdb;
    return $wpdb->_escape($data);
}

/**
 * @global wpdb $wpdb WordPress database abstraction object.
 */
function queries() {
    global $wpdb;
    $wpdb->query("DELETE FROM t WHERE id = " . $_GET['id']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    $wpdb->get_results($wpdb->prepare("SELECT * FROM t WHERE name = %s", $_GET['name']));
    $wpdb->get_var($wpdb->prepare("SELECT * FROM t WHERE name = '{$_GET['name']}' AND id = %d", 1));
//                 ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    echo $wpdb->get_var($wpdb->prepare("SELECT title FROM t WHERE id = %d", $_GET['id']));
    $wpdb->insert('wp_t', ['name' => $_POST['name']]);
    $wpdb->insert($_POST['table'], ['name' => 'x']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    $wpdb->query("SELECT 1 FROM t WHERE id = " . esc_sql($_GET['id']));
//                                               ^^^^^^^^^^^^^^^^^^^^ UnquotedSqlEscape: Quote-escaped request data placed in SQL outside quotes — escaping quotes doesn't stop injection there
    $wpdb->query("SELECT 1 FROM t WHERE id = '" . esc_sql($_GET['id']) . "'");
}

function untyped() {
    global $db;
    $db->query("DELETE FROM t WHERE id = " . $_GET['id']);
}
