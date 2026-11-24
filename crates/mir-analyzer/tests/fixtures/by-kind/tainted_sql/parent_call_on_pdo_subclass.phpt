===description===
`parent::prepare($sql)` in a `PDO` subclass calls the method on `$this`, so it is an
SQL sink like `$this->prepare($sql)`, also for callers passing request data through a
wrapper, as Drupal 7's `DatabaseConnection::prepareQuery()` does.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
abstract class Connection extends PDO {
    public function prepareQuery(string $query): PDOStatement|false {
        return parent::prepare($query);
    }

    public function direct(): void {
        parent::query((string) $_GET['sql']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    }
}

function wrapped(Connection $c): void {
    $c->prepareQuery((string) $_GET['sql']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
}

function literal(Connection $c): void {
    $c->prepareQuery('SELECT 1');
}
