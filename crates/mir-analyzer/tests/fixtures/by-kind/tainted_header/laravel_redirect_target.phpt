===description===
A request value as the start of a Laravel redirect target lets the client send users to another
site: `redirect($to)`, `redirect()->to()`, `redirect()->away()` and `Redirect::to()`. Targets
with a literal start and named routes stay on the site.
===config===
<mir>
  <frameworks>
    <framework name="laravel"/>
  </frameworks>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Illuminate\Routing {
    class Redirector {
        public function to(string $path, int $status = 302): object { return $this; }
        public function away(string $path, int $status = 302): object { return $this; }
        public function route(string $route, mixed $parameters = []): object { return $this; }
    }
}

namespace Illuminate\Support\Facades {
    class Redirect {
        public static function to(string $path, int $status = 302): object { return new \stdClass(); }
    }
}

namespace {
    /** @return \Illuminate\Routing\Redirector */
    function redirect(?string $to = null, int $status = 302): mixed {
        return new \Illuminate\Routing\Redirector();
    }
}

namespace App {
    use Illuminate\Support\Facades\Redirect;

    function targets(): void {
        redirect($_GET['next']);
//      ^^^^^^^^^^^^^^^^^^^^^^^ TaintedHeader: Tainted HTTP header — possible header injection or open redirect
        redirect()->to($_GET['next']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHeader: Tainted HTTP header — possible header injection or open redirect
        redirect()->away((string) $_GET['next']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHeader: Tainted HTTP header — possible header injection or open redirect
        Redirect::to($_GET['next']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHeader: Tainted HTTP header — possible header injection or open redirect
        redirect('/login?next=' . urlencode($_GET['next']));
        redirect()->route('home', ['q' => $_GET['q']]);
    }
}
