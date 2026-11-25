===description===
A Laravel `validate()` of the request returns only the validated keys, each safe for
the kinds its rules exclude (`integer`, `alpha_dash`, `in:`, `uuid`, ...), and once it
passes, reading those keys from the request again is safe too. Keys whose rules
don't restrict characters (`string`, `email`), nested keys and keys never validated
stay tainted, as does input validated on only one branch. `query()` and `get()` stay tainted:
validation checks `input()`, where a POST body wins over the query string they read first.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <MixedMethodCall errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <UndefinedMagicMethod errorLevel="suppress"/>
    <UndefinedMethod errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Symfony\Component\HttpFoundation {
    class Request {}
}

namespace Illuminate\Http {
    class Request extends \Symfony\Component\HttpFoundation\Request implements \ArrayAccess {
        public function __get(string $key): mixed { return null; }
        public function input(?string $key = null, mixed $default = null): mixed { return $default; }
        public function query(?string $key = null, mixed $default = null): mixed { return $default; }
        public function get(string $key, mixed $default = null): mixed { return $default; }
        /** @return array<string, mixed> */
        public function validate(array $rules): array { return []; }
        public function offsetExists(mixed $offset): bool { return false; }
        public function offsetGet(mixed $offset): mixed { return null; }
        public function offsetSet(mixed $offset, mixed $value): void {}
        public function offsetUnset(mixed $offset): void {}
    }
}

namespace Illuminate\Routing {
    abstract class Controller {
        /** @return array<string, mixed> */
        public function validate(\Illuminate\Http\Request $request, array $rules): array { return []; }
    }
}

namespace App {
    use Illuminate\Http\Request;

    final class PostController extends \Illuminate\Routing\Controller {
        public function show(Request $request): void {
            $data = $request->validate([
                'id' => 'required|integer',
                'slug' => ['required', 'alpha_dash'],
                'sort' => 'in:asc,desc',
                'title' => 'required|string',
                'tags.*' => 'integer',
            ]);
            echo $data['id'];
            echo $data['slug'];
            echo $data['sort'];
            echo $data['title'];
//          ^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
            echo $request->input('id');
            echo $request->id;
            echo $request['sort'];
            echo $request->input('title');
//          ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
            echo $request->input('other');
//          ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        }

        public function viaController(Request $request): void {
            $this->validate($request, ['page' => 'integer', 'email' => 'email']);
            echo $request->input('page');
            echo $request->input('email');
//          ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        }

        public function otherSource(Request $request): void {
            $request->validate(['name' => 'alpha', 'id' => 'integer']);
            echo $request->query('name');
//          ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
            echo $request->get('id');
//          ^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        }

        public function oneBranch(Request $request, bool $strict): void {
            if ($strict) {
                $request->validate(['id' => 'uuid']);
            }
            echo $request->input('id');
//          ^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        }
    }
}
