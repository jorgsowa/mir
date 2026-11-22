===description===
A hash or cipher algorithm read from the request lets the client downgrade it, such
as a webhook signature checked with an algorithm named in a request header.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Symfony\Component\HttpFoundation {
    class HeaderBag {
        public function get(string $key, ?string $default = null): ?string { return $default; }
    }
    class Request {
        public HeaderBag $headers;
        public function __construct() { $this->headers = new HeaderBag(); }
        public function getContent(): string { return ''; }
    }
}

namespace App {
    use Symfony\Component\HttpFoundation\Request;

    function verify(Request $request, string $secret): bool {
        $algorithm = (string) $request->headers->get('X-Signature-Algorithm');
        $expected = hash_hmac($algorithm, $request->getContent(), $secret);
//                  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ WeakCryptography: Weak cryptography: the algorithm comes from the request, so the client can pick a weak one
        return hash_equals($expected, (string) $request->headers->get('X-Signature'));
    }

    function digest(): string {
        return hash((string) $_GET['algo'], 'payload');
//             ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ WeakCryptography: Weak cryptography: the algorithm comes from the request, so the client can pick a weak one
    }

    function pinned(Request $request, string $secret): bool {
        $expected = hash_hmac('sha256', $request->getContent(), $secret);
        return hash_equals($expected, (string) $request->headers->get('X-Signature'));
    }
}
