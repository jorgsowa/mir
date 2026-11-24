===description===
Raw-SQL methods of Yii, CodeIgniter, CakePHP, Laminas and Joomla database classes take
the statement first; bound values in later arguments stay unreported.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace yii\db { class Connection { public function createCommand($sql = null, $params = []) {} } }
namespace CodeIgniter\Database { abstract class BaseConnection { public function query($sql, $binds = null) {} } }
namespace Cake\Database { class Connection { public function execute($sql, $params = []) {} } }
namespace Laminas\Db\Adapter { class Adapter { public function query($sql, $parameters = null) {} } }
namespace Joomla\Database { abstract class DatabaseDriver { public function setQuery($query) {} } }
namespace {
class CI_DB_driver { public function query($sql, $binds = false) {} }

function yii(yii\db\Connection $db): void {
    $db->createCommand('SELECT * FROM t WHERE a = ' . $_GET['a']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    $db->createCommand('SELECT * FROM t WHERE a = :a', [':a' => $_GET['a']]);
}

function codeigniter(CodeIgniter\Database\BaseConnection $db, CI_DB_driver $legacy): void {
    $db->query('SELECT * FROM t WHERE a = ' . $_GET['a']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    $legacy->query('SELECT * FROM t WHERE a = ?', [$_GET['a']]);
}

function cake(Cake\Database\Connection $db): void {
    $db->execute('SELECT * FROM t WHERE a = ' . $_GET['a']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
}

function laminas(Laminas\Db\Adapter\Adapter $db): void {
    $db->query('SELECT * FROM t WHERE a = ' . $_GET['a']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
}

function joomla(Joomla\Database\DatabaseDriver $db): void {
    $db->setQuery('SELECT * FROM t WHERE a = ' . $_GET['a']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
}
}
