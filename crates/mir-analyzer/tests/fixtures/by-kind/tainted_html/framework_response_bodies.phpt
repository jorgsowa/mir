===description===
Request data put in a response body is reported: Laravel's `response($content)`,
`response()->make()`, `Response::make()` and `new Illuminate\Http\Response()`, and Symfony's
`Response::setContent()`. JSON responses and content built only from literals aren't.
===config===
<mir>
  <frameworks>
    <framework name="laravel"/>
  </frameworks>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Symfony\Component\HttpFoundation {
    class Response {
        public function __construct(?string $content = '', int $status = 200, array $headers = []) {}
        public function setContent(?string $content): static { return $this; }
    }
    class JsonResponse extends Response {}
}

namespace Illuminate\Http {
    class Response extends \Symfony\Component\HttpFoundation\Response {
        public function __construct(mixed $content = '', int $status = 200, array $headers = []) {}
    }
}

namespace Illuminate\Contracts\Routing {
    interface ResponseFactory {
        public function make(mixed $content = '', int $status = 200, array $headers = []): \Illuminate\Http\Response;
        public function json(mixed $data = [], int $status = 200): \Symfony\Component\HttpFoundation\JsonResponse;
    }
}

namespace Illuminate\Support\Facades {
    class Response {
        public static function make(mixed $content = '', int $status = 200): \Illuminate\Http\Response {
            return new \Illuminate\Http\Response();
        }
    }
}

namespace {
    /** @return ($content is null ? \Illuminate\Contracts\Routing\ResponseFactory : \Illuminate\Http\Response) */
    function response(mixed $content = null, int $status = 200, array $headers = []): mixed {
        return null;
    }
}

namespace App {
    use Illuminate\Contracts\Routing\ResponseFactory;
    use Illuminate\Support\Facades\Response;
    use Symfony\Component\HttpFoundation\JsonResponse;

    function laravel(ResponseFactory $factory): void {
        response('<b>' . $_GET['name'] . '</b>');
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        $factory->make($_GET['name']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        Response::make($_GET['name']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        new \Illuminate\Http\Response($_GET['name']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        response('saved');
        $factory->json(['name' => $_GET['name']]);
    }

    function symfony(): void {
        (new \Symfony\Component\HttpFoundation\Response())->setContent($_GET['name']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        (new JsonResponse())->setContent($_GET['name']);
    }
}
