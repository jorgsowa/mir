===description===
An absolute URL the site builds for itself from the request's scheme, host and base path, as every absolute Drupal or
Symfony URL is, isn't SSRF: a forged `Host` header is reported as HostHeaderInjection instead. A URL taken from the
query string still is.
===config===
<mir>
  <issueHandlers>
    <HostHeaderInjection errorLevel="suppress"/>
    <PossiblyInvalidArgument errorLevel="suppress"/>
    <PossiblyNullMethodCall errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Symfony\Component\HttpFoundation {
    class InputBag {
        public function getString(string $key, string $default = ''): string { return $default; }
    }
    class Request {
        public InputBag $query;
        public function __construct() { $this->query = new InputBag(); }
        public function getSchemeAndHttpHost(): string { return ''; }
        public function getBasePath(): string { return ''; }
        public function getHttpHost(): string { return ''; }
    }
    class RequestStack {
        public function getCurrentRequest(): ?Request { return null; }
    }
}

namespace App {
    use Symfony\Component\HttpFoundation\Request;
    use Symfony\Component\HttpFoundation\RequestStack;

    final class UrlAssembler {
        public function __construct(private RequestStack $requestStack) {}

        public function build(string $uri, bool $absolute, bool $https): string {
            $request = $this->requestStack->getCurrentRequest();
            $base_path = $request->getBasePath() . '/';
            if ($absolute) {
                $base_url = $request->getSchemeAndHttpHost() . $base_path;
                $base = $https ? str_replace('http://', 'https://', $base_url) : $base_url;
            } else {
                $base = $base_path;
            }
            return $base . rawurlencode(ltrim($uri, '/'));
        }
    }

    function login(UrlAssembler $urls): void {
        $ch = curl_init($urls->build('user/login', true, true));
        curl_exec($ch);
    }

    function status(Request $request): void {
        $ch = curl_init('https://' . $request->getHttpHost() . '/status');
        curl_exec($ch);
    }

    function proxy(Request $request): void {
        $ch = curl_init($request->query->getString('url'));
//            ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSsrf: Tainted URL — possible server-side request forgery
        curl_exec($ch);
    }
}
