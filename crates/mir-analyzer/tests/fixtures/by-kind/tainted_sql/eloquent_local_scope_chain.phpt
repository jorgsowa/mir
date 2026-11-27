===description===
A builder call that names one of the model's local scopes (`scopeSelectSummary()`, or
a method taking the builder as with `#[Scope]`) returns the builder, so raw clauses
chained after it are SQL sinks. A name that is no scope still goes through `__call()`.
===config===
<mir>
  <issueHandlers>
    <UntracedTaint errorLevel="warning"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedMethodCall errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Illuminate\Database\Eloquent {
    /** @template TModel of Model */
    class Builder {
        /** @return $this */
        public function whereRaw(string $sql): static { return $this; }
        public function __call(string $method, array $parameters): mixed { return null; }
    }

    abstract class Model {
        /** @return Builder<static> */
        public static function query(): Builder { return new Builder(); }
    }
}

namespace App {
    use Illuminate\Database\Eloquent\Builder;
    use Illuminate\Database\Eloquent\Model;

    class Area extends Model {
        public function scopeSelectSummary(Builder $query): void {}
        protected function published(Builder $query): void {}
        public function label(string $prefix): string { return $prefix; }
    }

    function scopes(): void {
        Area::query()->selectSummary()->whereRaw('name = ' . $_GET['name']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
        Area::query()->published()->whereRaw('name = ' . $_GET['name']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    }

    function not_a_scope(): void {
        Area::query()->label('x')->whereRaw('name = ' . $_GET['name']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ UntracedTaint: Tainted data is passed to Area::query()->label('x')->whereRaw(), which can't be resolved because Illuminate\Database\Eloquent\Builder::label() is answered by __call(), so the sinks behind it aren't checked
    }
}
