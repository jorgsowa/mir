===description===
A class the program declares under a Laravel alias name keeps its own meaning.
===config===
<mir>
  <issueHandlers>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Illuminate\Support\Facades {
    class DB {
        public static function select(string $query): array { return []; }
    }
}

namespace {
    class DB {
        public static function select(string $query): array { return []; }
    }

    function search(): array {
        return DB::select('SELECT * FROM posts WHERE id = ' . $_GET['id']);
    }
}
