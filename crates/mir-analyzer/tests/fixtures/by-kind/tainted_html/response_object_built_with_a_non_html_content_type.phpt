===description===
A response object built with a literal JSON or plain-text `Content-Type` header doesn't render its body as HTML when
it later sends its headers in a loop and echoes the body. One built with an HTML content type, or without a literal
content type, keeps the body reported; the header loop still reports a tainted `Location`. A class that never sends
its headers keeps the body reported whatever content type it was built with.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
final class Response {
    public function __construct(
        public readonly string $body,
        public readonly int $status = 200,
        public readonly array $headers = [],
    ) {}

    public static function html(string $body): self {
        return new self($body, 200, ['Content-Type' => 'text/html; charset=UTF-8']);
    }

    public static function json(array $data): self {
        return new self((string) json_encode($data), 200, ['Content-Type' => 'application/json']);
    }

    public static function text(string $body): self {
        return new self($body, 200, ['content-type' => 'text/plain; charset=UTF-8']);
    }

    public static function custom(string $body, string $type): self {
        return new self($body, 200, ['Content-Type' => $type]);
    }

    public static function redirect(string $location): self {
        return new self('', 303, ['Location' => $location]);
    }

    public function send(): void {
        http_response_code($this->status);
        foreach ($this->headers as $name => $value) {
            header($name . ': ' . $value);
        }
        echo $this->body;
    }
}

function json(): void {
    $response = Response::json(['old' => $_POST]);
    $response->send();
}

function text(): void {
    $response = Response::text($_GET['q']);
    $response->send();
}

function html(): void {
    $response = Response::html($_GET['q']);
    $response->send();
//  ^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function custom(string $type): void {
    $response = Response::custom($_GET['q'], $type);
    $response->send();
//  ^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function redirect(): void {
    $response = Response::redirect($_SERVER['REQUEST_URI']);
    $response->send();
//  ^^^^^^^^^^^^^^^^^ TaintedHeader: Tainted HTTP header — possible header injection or open redirect
}

final class View {
    public function __construct(public string $title, public array $headers) {}

    public function render(): void {
        echo "<h1>{$this->title}</h1>";
    }
}

function view(): void {
    $view = new View($_GET['t'], ['Content-Type' => 'text/plain']);
    $view->render();
//  ^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
