===description===
Request data bound into a `LIKE` pattern between `%` wildcards keeps its own `%`
and `_` as wildcards, so a search for `%` matches every row and patterns such as
`%_%_%_%` force slow scans. Escaping them with `addcslashes()` or `str_replace()`
first is safe.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Doctrine\ORM {
    class QueryBuilder {
        public function setParameter(string|int $key, mixed $value, mixed $type = null): static { return $this; }
    }
}

namespace Illuminate\Database\Query {
    class Builder {
        public function where(mixed $column, mixed $operator = null, mixed $value = null, string $boolean = 'and'): static { return $this; }
    }
}

namespace App {
    use Doctrine\ORM\QueryBuilder;
    use Illuminate\Database\Query\Builder;

    function search(QueryBuilder $qb): void {
        $qb->setParameter('q', '%' . strtolower((string) $_GET['q']) . '%');
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ UnescapedLikeWildcard: Request data in a LIKE pattern without escaping % and _ — the client can match every row or force a slow scan
    }

    function prefix(\PDOStatement $stmt): void {
        $name = (string) $_GET['name'];
        $stmt->bindValue(':name', $name . '%');
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ UnescapedLikeWildcard: Request data in a LIKE pattern without escaping % and _ — the client can match every row or force a slow scan
    }

    function laravel(Builder $query): void {
        $query->where('email', 'like', "%{$_GET['email']}%");
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ UnescapedLikeWildcard: Request data in a LIKE pattern without escaping % and _ — the client can match every row or force a slow scan
    }

    function escaped(QueryBuilder $qb): void {
        $qb->setParameter('q', '%' . addcslashes((string) $_GET['q'], '%_\\') . '%');
    }

    function exact(QueryBuilder $qb, Builder $query): void {
        $qb->setParameter('q', $_GET['q']);
        $query->where('email', '=', $_GET['email']);
    }
}
