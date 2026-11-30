===description===
`getSchemeAndHttpHost()` starts with `http://` or `https://`, so it can't name a function or method; a bare host from `getHttpHost()` still can.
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
        public function getSchemeAndHttpHost(): string { return ''; }
        public function getHttpHost(): string { return ''; }
    }
}

namespace App {
    use Symfony\Component\HttpFoundation\Request;

    function base_url(Request $request): void {
        $base = $request->getSchemeAndHttpHost();
        $base();
    }

    function host(Request $request): void {
        $host = $request->getHttpHost();
        $host();
//      ^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
    }
}
