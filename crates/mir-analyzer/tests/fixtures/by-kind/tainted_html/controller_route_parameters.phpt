===description===
The router fills controller action parameters from the URL, so a string or untyped
parameter of a public action is request data: a method with a `#[Route]` attribute,
a method of a class extending Symfony's `AbstractController`, Laravel's `Controller`
or Drupal's `ControllerBase`, or a method of a `*Controller` class that also takes
the request. Typed scalar or object parameters, private and static methods, and
methods of other classes aren't sources, nor are methods a base controller declares
(`callAction()`). A route parameter is one path segment, without `/`, so it isn't
reported as a file path.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <UnusedMethod errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Symfony\Component\HttpFoundation {
    class Request {}
    class Response {
        public function __construct(?string $content = '', int $status = 200, array $headers = []) {}
    }
}

namespace Symfony\Component\Routing\Attribute {
    #[\Attribute(\Attribute::TARGET_METHOD | \Attribute::TARGET_CLASS)]
    class Route {
        public function __construct(string $path = '') {}
    }
}

namespace Symfony\Bundle\FrameworkBundle\Controller {
    abstract class AbstractController {}
}

namespace Illuminate\Routing {
    abstract class Controller {
        public function callAction(string $method, array $parameters): mixed { return null; }
    }
}

namespace Drupal\Core\Controller {
    abstract class ControllerBase {}
}

namespace App {
    use Symfony\Component\HttpFoundation\{Request, Response};
    use Symfony\Component\Routing\Attribute\Route;

    final class WebhookController {
        public function handle(string $type, Request $request): Response {
            return new Response('No webhook parser found for ' . $type, 404);
//                 ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        }

        public function ping(string $type): Response {
            return new Response('pong ' . $type);
        }
    }

    final class BlogPages {
        #[Route('/blog/{slug}/{page}')]
        public function show(string $slug, int $page, ?string $format = null): void {
            echo $page;
            echo $slug;
//          ^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
            echo $format;
//          ^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        }

        public function unrouted(string $slug): void {
            echo $slug;
        }
    }

    final class SymfonyPages extends \Symfony\Bundle\FrameworkBundle\Controller\AbstractController {
        public function view($name): void {
            echo $name;
//          ^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        }

        private function render(string $html): void {
            echo $html;
        }

        public static function build(string $name): void {
            echo $name;
        }
    }

    final class LaravelPosts extends \Illuminate\Routing\Controller {
        public function show(string $id): void {
            echo $id;
//          ^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        }

        public function __construct(string $prefix = '') {
            echo $prefix;
        }

        public function callAction(string $method, array $parameters): mixed {
            echo $method;
            return null;
        }

        public function delete(string $name, \PDO $pdo): void {
            unlink('/var/uploads/' . $name);
            $pdo->query("DELETE FROM posts WHERE name = '$name'");
//          ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
        }
    }

    final class DrupalPage extends \Drupal\Core\Controller\ControllerBase {
        public function title(string $key, \stdClass $node): void {
            echo $key;
//          ^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        }
    }
}
