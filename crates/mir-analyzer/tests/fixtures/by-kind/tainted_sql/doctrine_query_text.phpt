===description===
Doctrine copies DQL and query builder expressions into the query unchanged:
`EntityManagerInterface::createQuery()` and `createNativeQuery()`, `Query::setDQL()`, and the
`select()`, `where()`, `having()`, `groupBy()` and `orderBy()` families of the ORM and DBAL
query builders. Values bound with `setParameter()` stay unreported.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Doctrine\ORM {
    class Query {
        public function setDQL(string $dql): static { return $this; }
    }
    class QueryBuilder {
        public function select(mixed $select = null): static { return $this; }
        public function from(string $from, string $alias): static { return $this; }
        public function where(mixed $predicate): static { return $this; }
        public function andWhere(mixed ...$where): static { return $this; }
        public function orderBy(string $sort, ?string $order = null): static { return $this; }
        public function setParameter(string $key, mixed $value): static { return $this; }
    }
    interface EntityManagerInterface {
        public function createQuery(string $dql = ''): Query;
        public function createQueryBuilder(): QueryBuilder;
    }
}

namespace Doctrine\DBAL\Query {
    class QueryBuilder {
        public function select(string ...$expressions): static { return $this; }
        public function where(string $predicate): static { return $this; }
    }
}

namespace App {
    use Doctrine\ORM\EntityManagerInterface;
    use Doctrine\ORM\Query;

    function dql(EntityManagerInterface $em, Query $q): void {
        $em->createQuery("SELECT u FROM User u WHERE u.name = '" . $_GET['name'] . "'");
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
        $q->setDQL('SELECT u FROM User u ORDER BY ' . $_GET['sort']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
        $em->createQuery('SELECT u FROM User u WHERE u.name = :name');
    }

    function builder(EntityManagerInterface $em, \Doctrine\DBAL\Query\QueryBuilder $dbal): void {
        $em->createQueryBuilder()->select('u')->from('User', 'u')->where('u.name = ' . $_GET['name']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
        $em->createQueryBuilder()->andWhere('u.id = ' . $_GET['id']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
        $em->createQueryBuilder()->orderBy('u.' . $_GET['sort']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
        $em->createQueryBuilder()->where('u.name = :name')->setParameter('name', $_GET['name']);
        $dbal->where('a = ' . $_GET['a']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    }
}
