===description===
Guzzle, Symfony HttpClient and Laravel's `Http` client fetch the URL they are given, so a
URL whose start is request data can reach internal services. A fixed origin with request
data in the path, or request data after a literal `?` or `#` that only fills the query or
fragment of a configured URL, stays unreported.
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
namespace GuzzleHttp {
    interface ClientInterface {
        public function request(string $method, string $uri = '', array $options = []): object;
    }
    /** @method object get(string $uri, array $options = []) */
    class Client implements ClientInterface {
        public function request(string $method, string $uri = '', array $options = []): object { return $this; }
    }
}

namespace Symfony\Contracts\HttpClient {
    interface HttpClientInterface {
        public function request(string $method, string $url, array $options = []): object;
    }
}

namespace Illuminate\Http\Client {
    class PendingRequest {
        public function withToken(string $token): static { return $this; }
        public function get(string $url, array $query = []): object { return $this; }
    }
}

namespace Illuminate\Support\Facades {
    class Http {
        public static function get(string $url, array $query = []): object { return new \stdClass(); }
        public static function withToken(string $token): \Illuminate\Http\Client\PendingRequest {
            return new \Illuminate\Http\Client\PendingRequest();
        }
    }
}

namespace App {
    use GuzzleHttp\Client;
    use Illuminate\Support\Facades\Http;
    use Symfony\Contracts\HttpClient\HttpClientInterface;

    function guzzle(Client $client): void {
        $client->request('GET', $_GET['url']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSsrf: Tainted URL — possible server-side request forgery
        $client->get($_GET['url']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSsrf: Tainted URL — possible server-side request forgery
        $client->get('https://api.example.com/users/' . rawurlencode($_GET['id']));
    }

    function configured(Client $client, string $endpoint): void {
        $client->get($endpoint . '?q=' . $_GET['q']);
        $client->get("{$endpoint}#{$_GET['q']}");
        $client->get(sprintf('%s?ticket=%s', $endpoint, $_GET['ticket']));
        $client->get(sprintf('%s/%s', $endpoint, $_GET['path']));
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSsrf: Tainted URL — possible server-side request forgery
        $client->get($_GET['host'] . '?q=1');
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSsrf: Tainted URL — possible server-side request forgery
    }

    function symfony(HttpClientInterface $client): void {
        $client->request('GET', $_POST['webhook']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSsrf: Tainted URL — possible server-side request forgery
        $client->request('GET', 'https://api.example.com/users/' . rawurlencode($_POST['id']));
    }

    function laravel(): void {
        Http::get($_GET['feed']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSsrf: Tainted URL — possible server-side request forgery
        Http::withToken('t')->get($_GET['feed']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSsrf: Tainted URL — possible server-side request forgery
        Http::get('https://api.example.com/feeds', ['q' => $_GET['q']]);
    }
}
