===description===
An outgoing request whose URL is built from the request's `Host` header lets the
client point it, and the service URL or ticket it carries, at their own server: a
CAS validation URL whose `service` comes from `getSchemeAndHttpHost()`. Also through
a method or function of the program's own that returns such a URL. A configured
URL isn't reported.
===config===
<mir>
  <issueHandlers>
    <MixedArrayAccess errorLevel="suppress"/>
    <PossiblyInvalidArgument errorLevel="suppress"/>
    <TaintedFile errorLevel="suppress"/>
    <TaintedSsrf errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Symfony\Contracts\HttpClient {
    interface HttpClientInterface {
        public function request(string $method, string $url, array $options = []): object;
    }
}

namespace Symfony\Component\HttpFoundation {
    class Request {
        public function getSchemeAndHttpHost(): string { return ''; }
        public function getPathInfo(): string { return ''; }
    }
}

namespace App {
    use Symfony\Component\HttpFoundation\Request;
    use Symfony\Contracts\HttpClient\HttpClientInterface;

    final class CasHandler {
        public function __construct(
            private HttpClientInterface $client,
            private Request $request,
            private string $validationUrl,
            private string $serviceUrl,
        ) {}

        public function validate(string $ticket): object {
            return $this->client->request('GET', $this->validationUrl($ticket));
//                 ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ HostHeaderInjection: Outgoing request URL built from the request's Host header — the client can point it at their own server
        }

        public function status(): string {
            return (string) file_get_contents($this->request->getSchemeAndHttpHost() . '/status');
//                          ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ HostHeaderInjection: Outgoing request URL built from the request's Host header — the client can point it at their own server
        }

        public function configured(string $ticket): object {
            return $this->client->request('GET', $this->validationUrl . '?ticket=' . urlencode($ticket) . '&service=' . urlencode($this->serviceUrl));
        }

        private function validationUrl(string $ticket): string {
            return \sprintf(
                '%s?ticket=%s&service=%s',
                $this->validationUrl,
                urlencode($ticket),
                urlencode($this->request->getSchemeAndHttpHost() . $this->request->getPathInfo()),
            );
        }
    }

    function ping(): void {
        $ch = curl_init();
        curl_setopt($ch, CURLOPT_URL, 'https://' . $_SERVER['HTTP_HOST'] . '/health');
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ HostHeaderInjection: Outgoing request URL built from the request's Host header — the client can point it at their own server
    }
}
