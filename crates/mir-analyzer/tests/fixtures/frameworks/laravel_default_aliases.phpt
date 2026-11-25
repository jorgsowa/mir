===description===
In a Laravel app the global names `AliasLoader` registers by default, such as `DB` and
`Route`, stand for their facades when no class of that name exists, so `use DB;` and
`\DB::select()` reach the facade's sinks instead of an undefined class.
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
namespace Illuminate\Support\Facades {
    class DB {
        public static function select(string $query, array $bindings = []): array { return []; }
    }
}

namespace App\Http\Controllers {
    use DB;

    function search(): array {
        return DB::select("SELECT * FROM posts WHERE title = '" . $_GET['q'] . "'");
//             ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    }

    function fullyQualified(): array {
        return \DB::select('SELECT * FROM posts WHERE id = ' . $_GET['id']);
//             ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    }
}
