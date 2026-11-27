===description===
A PSR or Symfony container's `get(Foo::class)` returns a `Foo`, so sinks on the
service are checked. A string id says nothing about the class and stays unresolved,
and so does Symfony's two-argument form, which can return null instead.
===config===
<mir>
  <issueHandlers>
    <UntracedTaint errorLevel="warning"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedMethodCall errorLevel="suppress"/>
    <PossiblyNullReference errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Psr\Container {
    interface ContainerInterface {
        /** @return mixed */
        public function get(string $id);
        public function has(string $id): bool;
    }
}

namespace Symfony\Component\DependencyInjection {
    interface ContainerInterface extends \Psr\Container\ContainerInterface {
        public function get(string $id, int $invalidBehavior = 1): ?object;
    }
}

namespace App {
    use Psr\Container\ContainerInterface;

    function psr(ContainerInterface $container): void {
        $pdo = $container->get(\PDO::class);
        $pdo->query('SELECT * FROM users WHERE id = ' . $_GET['id']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
        $container->get('database')->query('SELECT * FROM users WHERE id = ' . $_GET['id']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ UntracedTaint: Tainted data is passed to $container->get('database')->query(), which can't be resolved because Psr\Container\ContainerInterface::get() returns mixed, so the sinks behind it aren't checked
    }

    function symfony(\Symfony\Component\DependencyInjection\ContainerInterface $container): void {
        $container->get(\PDO::class)->exec('DELETE FROM users WHERE id = ' . $_POST['id']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
        $container->get(\PDO::class, 2)?->exec('DELETE FROM users WHERE id = ' . $_POST['id']);
    }
}
