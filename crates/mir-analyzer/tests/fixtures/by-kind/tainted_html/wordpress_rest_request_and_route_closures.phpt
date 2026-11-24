===description===
A WordPress REST request's parameters, body and headers are request data, read
through its accessors or as array offsets. The string and untyped parameters of
a closure registered with Laravel's `Route::get()` and the other verbs are filled
from the URL, like a controller action's.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingClosureReturnType errorLevel="suppress"/>
    <MixedArrayOffset errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Illuminate\Support\Facades {
    class Route {
        public static function get(string $uri, mixed $action): void {}
        public static function post(string $uri, mixed $action): void {}
    }
}

namespace App {
    use Illuminate\Support\Facades\Route;

    Route::get('/users/{name}', function (string $name, int $page) {
        echo $name;
//      ^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        echo $page;
    });
    Route::post('/tags/{tag}', fn ($tag) => print($tag));
//                                          ^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

namespace {
    class WP_REST_Request implements ArrayAccess {
        /** @var array<string, mixed> */
        private array $params = [];
        public function get_param(string $key): mixed { return $this->params[$key] ?? null; }
        public function get_body(): string { return ''; }
        public function offsetExists(mixed $offset): bool { return isset($this->params[$offset]); }
        public function offsetGet(mixed $offset): mixed { return $this->params[$offset] ?? null; }
        public function offsetSet(mixed $offset, mixed $value): void { $this->params[$offset] = $value; }
        public function offsetUnset(mixed $offset): void { unset($this->params[$offset]); }
    }

    final class Items_Controller {
        /** @param WP_REST_Request $request */
        public function get_item($request): void {
            echo $request->get_param('id');
//          ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
            echo $request['slug'];
//          ^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
            echo $request->get_body();
//          ^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        }
    }
}
