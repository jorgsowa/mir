===description===
A `@param` naming a class that doesn't exist doesn't hide the native `Request` hint, so reads
of the request stay tainted.
===config===
<mir>
  <issueHandlers>
    <UndefinedDocblockClass errorLevel="suppress"/>
    <MixedArgument errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Symfony\Component\HttpFoundation {
    class Request {}
}

namespace Illuminate\Http {
    class Request extends \Symfony\Component\HttpFoundation\Request {
        public function get(string $key, mixed $default = null): mixed { return $default; }
    }
}

namespace Illuminate\Support\Facades {
    class DB {
        public static function select(string $query, array $bindings = []): array { return []; }
    }
}

namespace App {
    use Illuminate\Http\Request;
    use Illuminate\Support\Facades\DB;

    final class PostController {
        /**
         * @param FormRequest $request
         */
        public function find(Request $request): array {
            return DB::select('SELECT * FROM posts WHERE content LIKE "%' . $request->get('query') . '%"');
//                 ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
        }
    }
}
