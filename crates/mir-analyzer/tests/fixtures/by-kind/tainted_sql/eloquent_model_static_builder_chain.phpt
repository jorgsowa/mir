===description===
A model forwards static calls it doesn't declare to a new Eloquent builder, so
`User::where(...)` is a builder when the builder method returns itself, and raw clauses
chained on it are SQL sinks. Methods that don't always return the builder (`find()` may return
a model) stay untyped.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedMethodCall errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Illuminate\Database\Query {
    class Builder {
        /** @return $this */
        public function orderBy(string $column, string $direction = 'asc') { return $this; }
        /** @return $this */
        public function orderByRaw(string $sql, array $bindings = []) { return $this; }
        public function exists(): bool { return false; }
    }
}

namespace Illuminate\Database\Eloquent {
    /** @mixin \Illuminate\Database\Query\Builder */
    class Builder {
        /** @return $this */
        public function where(mixed $column, mixed $value = null) { return $this; }
        /** @return \Illuminate\Database\Eloquent\Model|static|null */
        public function find(mixed $id) { return null; }
        public function __call(string $method, array $parameters): mixed { return $this; }
    }
    abstract class Model {
        public static function __callStatic($method, $parameters) {
            return (new Builder())->$method(...$parameters);
        }
    }
}

namespace App {
    use Illuminate\Database\Eloquent\Model;

    class User extends Model {}

    function chained(): void {
        User::where('active', 1)->orderByRaw($_GET['sort']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
        User::orderBy('name')->orderByRaw($_GET['sort']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
        User::where('name', $_GET['name'])->orderByRaw('name desc');
        $user = User::find(1);
//      ^^^^^^^^^^^^^^^^^^^^^ MixedAssignment: Variable $user is assigned a mixed type
        if ($user) {
            echo 'user';
        }
        $found = User::exists();
//      ^^^^^^^^^^^^^^^^^^^^^^^ MixedAssignment: Variable $found is assigned a mixed type
        if ($found) {
            echo 'found';
        }
    }
}
