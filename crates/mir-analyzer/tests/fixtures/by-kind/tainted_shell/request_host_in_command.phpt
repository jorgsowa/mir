===description===
Symfony rejects a `Host` header with characters outside `[-a-zA-Z0-9_.:\[\]]`, so a host from `getHost()`,
`getHttpHost()` or `getSchemeAndHttpHost()` holds no shell metacharacter, as when Drupal derives the site directory it
scans for themes from the host. The request URI still can.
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
        public static function createFromGlobals(): static { return new static(); }
        public function getHttpHost(): string { return ''; }
        public function getHost(): string { return ''; }
        public function getRequestUri(): string { return ''; }
    }
}

namespace App {
    use Symfony\Component\HttpFoundation\Request;

    function site_path(Request $request): string {
        $host_parts = explode('.', implode('.', array_reverse(explode(':', rtrim($request->getHttpHost(), '.')))));
        return 'sites/' . implode('.', $host_parts);
    }

    function revision(): string {
        $dir = site_path(Request::createFromGlobals());
        return (string) shell_exec("git rev-list --max-count=1 HEAD -C {$dir}");
    }

    function host(Request $request): string {
        return (string) shell_exec('ping -c 1 ' . $request->getHost());
    }

    function uri(Request $request): string {
        return (string) shell_exec('curl ' . $request->getRequestUri());
//                      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
    }
}
