===description===
With `taintPublicApi`, the string, array and untyped parameters of public functions
and methods are taint sources, as a library's caller fills them. Private and
protected methods, and parameters typed `int` or with a class, stay clean.
===config===
<mir taintPublicApi="true">
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function find_user(PDO $db, string $name): void {
    $db->query("SELECT * FROM users WHERE name = '$name'");
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
}

final class Repository {
    public function __construct(private PDO $db) {}

    public function byColumn(string $column, int $id): void {
        $this->db->query("SELECT * FROM t WHERE $column = $id");
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    }

    public function byFilters(array $filters): void {
        $this->db->query('SELECT * FROM t WHERE a = ' . $filters['a']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    }

    private function internal(string $sql): void {
        $this->db->query($sql);
    }

    protected function inherited($sql): void {
        $this->db->query($sql);
    }
}
