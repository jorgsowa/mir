===description===
Laravel's raw-SQL entry points take the statement first: `DB::select()` and the other
connection methods, `DB::raw()`, and the `*Raw()` clauses of the query builder, Eloquent
builders and models. Bound values in later arguments and fixed statements stay unreported.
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
namespace Illuminate\Database {
    interface ConnectionInterface {
        public function select(string $query, array $bindings = []): array;
        public function statement(string $query, array $bindings = []): bool;
    }
}

namespace Illuminate\Database\Query {
    class Builder {
        public function whereRaw(string $sql, array $bindings = []): static { return $this; }
        public function orderByRaw(string $sql, array $bindings = []): static { return $this; }
        public function where(string $column, mixed $value): static { return $this; }
    }
}

namespace Illuminate\Database\Eloquent {
    abstract class Model {}
}

namespace Illuminate\Support\Facades {
    class DB {
        public static function select(string $query, array $bindings = []): array { return []; }
        public static function raw(string $value): object { return new \stdClass(); }
        public static function table(string $table): \Illuminate\Database\Query\Builder {
            return new \Illuminate\Database\Query\Builder();
        }
    }
}

namespace App {
    use Illuminate\Database\ConnectionInterface;
    use Illuminate\Database\Eloquent\Model;
    use Illuminate\Support\Facades\DB;

    /** @method static \Illuminate\Database\Query\Builder whereRaw(string $sql, array $bindings = []) */
    class User extends Model {}

    function facade(): void {
        DB::select("SELECT * FROM users WHERE name = '" . $_GET['name'] . "'");
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
        DB::raw('COUNT(' . $_GET['column'] . ')');
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
        DB::select('SELECT * FROM users WHERE name = ?', [$_GET['name']]);
    }

    function connection(ConnectionInterface $db): void {
        $db->statement('DELETE FROM users WHERE id = ' . $_GET['id']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    }

    function builder(): void {
        DB::table('users')->whereRaw('name = ?', [$_GET['name']]);
        DB::table('users')->orderByRaw($_GET['sort']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
        DB::table('users')->where('name', $_GET['name']);
    }

    function model(): void {
        User::whereRaw("name = '{$_GET['name']}'");
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
        User::whereRaw('name = ?', [$_GET['name']]);
    }
}
