===description===
A path that matched its signature from the program's own signing method in
`hash_equals()` was produced by whoever holds the key, as an image style's
derivative token is, also when the signature was assigned to a variable first.
An unkeyed hash such as `md5()` proves nothing: anyone can compute it, and a
signature no longer covers its path once the path is reassigned or when only one
branch computed it.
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
    class ParameterBag {
        public function getString(string $key, string $default = ''): string { return $default; }
    }
    class Request {
        public ParameterBag $query;
        public function __construct() { $this->query = new ParameterBag(); }
    }
}

namespace App {
use Symfony\Component\HttpFoundation\Request;

final class Downloads {
    public function __construct(private string $key) {}

    public function signed(): string {
        $path = (string) $_GET['file'];
        if (!hash_equals($this->sign($path), (string) $_GET['token'])) {
            throw new \RuntimeException('Invalid token');
        }
        return (string) file_get_contents($path);
    }

    public function reversed(): string {
        $path = (string) $_GET['file'];
        if (!hash_equals((string) $_GET['token'], $this->sign($path))) {
            throw new \RuntimeException('Invalid token');
        }
        return (string) file_get_contents($path);
    }

    public function fromRequest(Request $request): string {
        $path = $request->query->getString('file');
        if (!hash_equals($request->query->getString('token'), $this->sign($path))) {
            throw new \RuntimeException('Invalid token');
        }
        return (string) file_get_contents($path);
    }

    public function assignedFirst(): string {
        $path = (string) $_GET['file'];
        $signature = $this->sign($path);
        if (!hash_equals($signature, (string) $_GET['token'])) {
            throw new \RuntimeException('Invalid token');
        }
        return (string) file_get_contents($path);
    }

    public function reassignedAfterSigning(): string {
        $path = (string) $_GET['file'];
        $signature = $this->sign($path);
        $path = (string) $_GET['other'];
        if (!hash_equals($signature, (string) $_GET['token'])) {
            throw new \RuntimeException('Invalid token');
        }
        return (string) file_get_contents($path);
//                      ^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
    }

    public function signedOnOneBranch(bool $sign): string {
        $path = (string) $_GET['file'];
        $signature = (string) $_GET['token'];
        if ($sign) {
            $signature = $this->sign($path);
        }
        if (!hash_equals($signature, (string) $_GET['token'])) {
            throw new \RuntimeException('Invalid token');
        }
        return (string) file_get_contents($path);
//                      ^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
    }

    public function unkeyed(): string {
        $path = (string) $_GET['file'];
        if (!hash_equals(md5($path), (string) $_GET['token'])) {
            throw new \RuntimeException('Invalid token');
        }
        return (string) file_get_contents($path);
//                      ^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
    }

    private function sign(string $data): string {
        return hash_hmac('sha256', $data, $this->key);
    }
}
}
