===description===
Request data kept in framework state is a source: Symfony request attributes and PSR-7
request attributes named by a route parameter (the router keeps its own entries under
`_` keys, and a dynamic key may name one), Yii's request headers and other magic
request properties, Laravel input flashed to the session (`old()`, `getOldInput()`), and
Joomla's `getUserStateFromRequest()` unless its type argument filters the value. A route
parameter is one path segment, so it isn't reported as a file path.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <UndefinedFunction errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Symfony\Component\HttpFoundation {
    class ParameterBag { public function get(string $key, mixed $default = null): mixed { return null; } }
    class Request { public ParameterBag $attributes; }
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ MissingConstructor: Class Symfony\Component\HttpFoundation\Request has uninitialized properties but no constructor
}
namespace Psr\Http\Message { interface ServerRequestInterface { public function getAttribute(string $name, $default = null); } }
namespace yii\web {
    class HeaderCollection { public function get($name, $default = null, $first = true) {} }
    /** @property-read HeaderCollection $headers */
    class Request { public function getHeaders(): HeaderCollection { return new HeaderCollection(); } }
}
namespace Joomla\CMS\Application { class CMSApplication { public function getUserStateFromRequest($key, $request, $default = null, $type = 'none') {} } }
namespace Illuminate\Session { class Store { public function getOldInput($key = null) {} } }
namespace {
function symfony(Symfony\Component\HttpFoundation\Request $r, string $key): void {
    echo $r->attributes->get('id');
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo $r->attributes->get('_route');
    echo $r->attributes->get($key);
    include $r->attributes->get('id');
}

function psr7(Psr\Http\Message\ServerRequestInterface $r): void {
    echo $r->getAttribute('slug');
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo $r->getAttribute('__route__');
}

function yii(yii\web\Request $r): void {
    echo $r->headers->get('X-Name');
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo $r->getHeaders()->get('X-Name');
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function joomla(Joomla\CMS\Application\CMSApplication $app): void {
    echo $app->getUserStateFromRequest('com_x.search', 'search');
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo $app->getUserStateFromRequest('com_x.id', 'id', 0, 'int');
}

function laravel(Illuminate\Session\Store $session): void {
    echo old('name');
//  ^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo $session->getOldInput('name');
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
}
