===description===
`request()->input('q')` reads input: the helper's conditional return resolves to the request when the key is omitted.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Symfony\Component\HttpFoundation {
    class Request {}
}

namespace Illuminate\Http {
    class Request extends \Symfony\Component\HttpFoundation\Request {
        public function input(?string $key = null): mixed { return null; }
        public function query(?string $key = null): mixed { return null; }
    }
}

namespace {
    class Config {
        public function input(string $key): string { return 'static'; }
    }

    /**
     * @return ($key is null ? \Illuminate\Http\Request : mixed)
     */
    function request(?string $key = null): mixed { return null; }

    function config(): Config { return new Config(); }

    function chained(): void {
        echo request()->input('q');
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        echo request()->query('q');
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        echo config()->input('q');
    }
}
