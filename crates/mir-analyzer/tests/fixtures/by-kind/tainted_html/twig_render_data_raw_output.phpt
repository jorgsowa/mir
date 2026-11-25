===description===
Data a Symfony controller renders into a Twig template reaches its raw output: `|raw`, any
output under `{% autoescape false %}`, a `{% for %}` loop or `{% set %}` over it, an included
template, and `app.request` read in the template itself. Auto-escaped output, a value escaped
before `raw` and request data the template never prints raw stay unreported.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <MissingConstructor errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file:vendor/symfony/classes.php===
<?php
namespace Symfony\Component\HttpFoundation {
    class InputBag {
        public function get(string $key, mixed $default = null): mixed { return $default; }
    }
    class Request {
        public InputBag $query;
    }
    class Response {}
}

namespace Symfony\Bundle\FrameworkBundle\Controller {
    abstract class AbstractController {
        protected function render(string $view, array $parameters = []): \Symfony\Component\HttpFoundation\Response {
            return new \Symfony\Component\HttpFoundation\Response();
        }
    }
}

namespace Twig {
    class Environment {
        public function render(string $name, array $context = []): string { return ''; }
    }
}
===file:src/Controller/PostController.php===
<?php
namespace App\Controller;

use Symfony\Bundle\FrameworkBundle\Controller\AbstractController;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\Response;
use Twig\Environment;

final class PostController extends AbstractController {
    public function show(Request $request): Response {
        return $this->render('post/show.html.twig', ['body' => $request->query->get('body'), 'title' => $request->query->get('title')]);
//             ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }

    public function escaped(Request $request): Response {
        return $this->render('post/escaped.html.twig', ['body' => $request->query->get('body')]);
    }

    public function noEscape(Request $request): Response {
        return $this->render('post/raw_block.html.twig', ['note' => $request->query->get('note')]);
//             ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }

    public function list(Request $request, Environment $twig): string {
        return $twig->render('post/list.html.twig', ['tags' => $request->query->get('tags')]);
//             ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }

    public function search(): Response {
        return $this->render('search.html.twig');
//             ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }
}
===file:templates/post/show.html.twig===
<h1>{{ title }}</h1>
{% include 'post/_body.html.twig' %}
===file:templates/post/_body.html.twig===
{# {{ body|raw }} in a comment #}
<div>{{ body|raw }}</div>
===file:templates/post/escaped.html.twig===
<div>{{ body|escape|raw }}</div>
<div>{{ body }}</div>
===file:templates/post/raw_block.html.twig===
{% autoescape false %}
    <p>{{ note }}</p>
{% endautoescape %}
===file:templates/post/list.html.twig===
{% for tag in tags %}
    {% set label = tag ~ '!' %}
    <li>{{ label|raw }}</li>
{% endfor %}
===file:templates/search.html.twig===
<p>{{ app.request.query.get('q')|raw }}</p>
