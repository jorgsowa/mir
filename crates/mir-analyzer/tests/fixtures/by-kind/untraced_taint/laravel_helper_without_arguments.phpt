===description===
Older Laravel versions declare `redirect()` as returning a redirector or a response.
Called with no arguments it is the redirector, so a chain like
`redirect()->route('home')->with(...)` resolves. With a target it is the response,
whose `route()` only `__call()` answers.
===config===
<mir>
  <frameworks>
    <framework name="laravel"/>
  </frameworks>
  <issueHandlers>
    <UntracedTaint errorLevel="warning"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedMethodCall errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Illuminate\Http {
    class RedirectResponse {
        public function with(string|array $key, mixed $value = null): static { return $this; }
//                           ^^^^^^^^^^^^^^^^^ UnusedParam: Parameter $key is never used
//                                              ^^^^^^^^^^^^^^^^^^^ UnusedParam: Parameter $value is never used
        public function __call(string $method, array $parameters): mixed { return null; }
    }
}

namespace Illuminate\Routing {
    class Redirector {
        public function route(string $route, mixed $parameters = []): \Illuminate\Http\RedirectResponse {
//                            ^^^^^^^^^^^^^ UnusedParam: Parameter $route is never used
//                                           ^^^^^^^^^^^^^^^^^^^^^^ UnusedParam: Parameter $parameters is never used
            return new \Illuminate\Http\RedirectResponse();
        }
    }
}

namespace {
    /** @return \Illuminate\Routing\Redirector|\Illuminate\Http\RedirectResponse */
    function redirect($to = null, $status = 302) {
//                    ^^^ MissingParamType: Parameter $to of redirect() has no type annotation
//                    ^^^^^^^^^^ UnusedParam: Parameter $to is never used
//                                ^^^^^^^ MissingParamType: Parameter $status of redirect() has no type annotation
//                                ^^^^^^^^^^^^^ UnusedParam: Parameter $status is never used
        return new \Illuminate\Routing\Redirector();
    }
}

namespace App {
    function update(): void {
        redirect()->route('users')->with('success', 'Saved ' . $_POST['name']);
        redirect('/users')->route('users')->with('success', 'Saved ' . $_POST['name']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ UntracedTaint: Tainted data is passed to redirect('/users')->route('users')->with(), which can't be resolved because Illuminate\Http\RedirectResponse::route() is answered by __call(), so the sinks behind it aren't checked
    }
}
