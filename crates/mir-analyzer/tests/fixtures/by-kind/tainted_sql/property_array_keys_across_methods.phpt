===description===
An array stored in a property keeps its keys apart across methods: a method that reads one key of it reaches a sink only with the taint stored under that key, whether the array is stored by a call on the object or through the object's own methods.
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
final class WQ {
    public array $query_vars = [];
    public function __construct(private \mysqli $db) {}
    public function parse(array $q): void { $this->query_vars = $q; }
    public function run(): void {
        $this->db->query("SELECT * FROM t ORDER BY " . $this->query_vars['orderby']);
    }
    public function runAll(): void {
        $this->db->query("SELECT * FROM t WHERE " . $this->query_vars['id']);
    }
    public function byReference(): void {
        $q = &$this->query_vars;
        $this->db->query("SELECT * FROM t ORDER BY " . $q['orderby']);
    }
    public function byCopy(): void {
        $q = $this->query_vars;
        $this->db->query("SELECT * FROM t ORDER BY " . $q['orderby']);
    }
    public function query(array $q): void { $this->parse($q); $this->run(); }
    public function queryAll(array $q): void { $this->parse($q); $this->runAll(); }
}

function otherKeyTainted(\mysqli $db): void {
    $w = new WQ($db);
    $w->parse(['orderby' => 'date', 'id' => $_GET['id']]);
    $w->run();
}

function readKeyTainted(\mysqli $db): void {
    $w = new WQ($db);
    $w->parse(['orderby' => $_GET['o'], 'id' => 1]);
    $w->run();
//  ^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
}

function throughOwnMethods(\mysqli $db): void {
    (new WQ($db))->query(['orderby' => 'date', 'id' => $_GET['id']]);
}

function throughOwnMethodsTainted(\mysqli $db): void {
    (new WQ($db))->queryAll(['orderby' => 'date', 'id' => $_GET['id']]);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
}

function readThroughLocals(\mysqli $db): void {
    $w = new WQ($db);
    $w->parse(['orderby' => 'date', 'id' => $_GET['id']]);
    $w->byReference();
    $w->byCopy();
}

function readThroughLocalsTainted(\mysqli $db): void {
    $w = new WQ($db);
    $w->parse(['orderby' => $_GET['o']]);
    $w->byCopy();
//  ^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
}
