===description===
`Request::getUri()` starts with the request's own scheme and host, which carry no SSRF, so the
client picks only the path and query of a URL aimed at this host.
===config===
<mir>
  <issueHandlers>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Symfony\Component\HttpFoundation {
    class Request {
        public function getUri(): string { return ''; }
        public function get(string $key): mixed { return null; }
    }
}

namespace App {
    use Symfony\Component\HttpFoundation\Request;

    function forward(Request $request, \CurlHandle $ch): void {
        curl_setopt($ch, CURLOPT_URL, $request->getUri());
    }

    function proxy(Request $request, \CurlHandle $ch): void {
        curl_setopt($ch, CURLOPT_URL, (string) $request->get('url'));
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSsrf: Tainted URL — possible server-side request forgery
    }
}
