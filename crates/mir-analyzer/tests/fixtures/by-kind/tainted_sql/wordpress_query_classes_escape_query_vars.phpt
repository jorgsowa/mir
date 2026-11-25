===description===
WordPress's query classes (`WP_Query`, `WP_User_Query`, `WP_Term_Query` and the other core
`WP_*_Query` classes) escape, cast or allowlist each query var before it reaches SQL, so request
data passed to them as query vars isn't reported. The same body in a plugin's own class is, as
is request data in a statement the program passes to `$wpdb` itself.
===config===
<mir>
  <frameworks>
    <framework name="wordpress"/>
  </frameworks>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
class wpdb {
    public function get_results(string $query): array { return []; }
    public function query(string $query): int { return 0; }
}

class WP_Query {
    public array $query_vars = [];
    public function __construct(private wpdb $db, array $query = []) {
        $this->query_vars = $query;
        $this->get_posts();
    }
    public function get_posts(): array {
        return $this->db->get_results("SELECT * FROM posts WHERE post_title LIKE '%" . $this->query_vars['s'] . "%'");
    }
}

class Plugin_Query {
    public array $query_vars = [];
    public function __construct(private wpdb $db, array $query = []) {
        $this->query_vars = $query;
        $this->get_posts();
    }
    public function get_posts(): array {
        return $this->db->get_results("SELECT * FROM posts WHERE post_title LIKE '%" . $this->query_vars['s'] . "%'");
    }
}

function search(wpdb $db): void {
    new WP_Query($db, ['s' => $_GET['s']]);
    new Plugin_Query($db, ['s' => $_GET['s']]);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    $db->query("DELETE FROM posts WHERE ID = " . $_GET['id']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
}
