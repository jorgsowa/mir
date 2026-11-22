===description===
Request data in the content of a Symfony `Response` is rendered as HTML, unless the
headers give a content type HTML can't run in. `JsonResponse` encodes its data.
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
namespace Symfony\Component\HttpFoundation {
    class ParameterBag {
        /** @return mixed */
        public function get(string $key, mixed $default = null) { return $default; }
    }
    class Request {
        public ParameterBag $query;
        public function __construct() { $this->query = new ParameterBag(); }
        public function getBasePath(): string { return ''; }
    }
    class Response {
        public function __construct(?string $content = '', int $status = 200, array $headers = []) {}
    }
    class RedirectResponse extends Response {
        public function __construct(string $url, int $status = 302, array $headers = []) {}
    }
    class JsonResponse extends Response {
        public function __construct(mixed $data = null, int $status = 200, array $headers = []) {}
    }
}

namespace App {
    use Symfony\Component\HttpFoundation\{JsonResponse, Request, Response};

    function unknownType(): Response {
        return new Response('Unknown type ' . $_GET['type'], 404);
//             ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }

    function unknownFormat(Request $request): Response {
        return new Response(sprintf('Unknown format "%s"', $request->query->get('format')), 406);
//             ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }

    function plainText(): Response {
        return new Response('Unknown type ' . $_GET['type'], 404, ['Content-Type' => 'text/plain; charset=UTF-8']);
    }

    function json(): Response {
        return new JsonResponse($_GET['type']);
    }

    function escaped(): Response {
        return new Response(htmlspecialchars((string) $_GET['type']));
    }
}
