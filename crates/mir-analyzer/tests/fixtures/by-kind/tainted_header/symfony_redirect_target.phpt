===description===
A request value as the target of a Symfony `RedirectResponse` or
`AbstractController::redirect()` lets the client send users to another site. A target
with a literal start, or the request's base path, stays on the site.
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
namespace Symfony\Component\HttpFoundation {
    class ParameterBag {
        /** @return mixed */
        public function get(string $key, mixed $default = null) { return $default; }
    }
    class Request {
        public ParameterBag $query;
        public function __construct() { $this->query = new ParameterBag(); }
        public function getBasePath(): string { return ''; }
    }
    class Response {
        public function __construct(?string $content = '', int $status = 200, array $headers = []) {}
    }
    class RedirectResponse extends Response {
        public function __construct(string $url, int $status = 302, array $headers = []) {}
    }
    class JsonResponse extends Response {
        public function __construct(mixed $data = null, int $status = 200, array $headers = []) {}
    }
}

namespace Symfony\Bundle\FrameworkBundle\Controller {
    use Symfony\Component\HttpFoundation\RedirectResponse;

    abstract class AbstractController {
        protected function redirect(string $url, int $status = 302): RedirectResponse {
            return new RedirectResponse('/', $status);
        }
    }
}

namespace App {
    use Symfony\Bundle\FrameworkBundle\Controller\AbstractController;
    use Symfony\Component\HttpFoundation\{RedirectResponse, Request};

    final class LoginController extends AbstractController {
        public function next(): RedirectResponse {
            return new RedirectResponse((string) $_GET['next']);
//                 ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHeader: Tainted HTTP header — possible header injection or open redirect
        }

        public function back(): RedirectResponse {
            return $this->redirect((string) $_GET['next']);
//                 ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHeader: Tainted HTTP header — possible header injection or open redirect
        }

        public function target(Request $request): RedirectResponse {
            return new RedirectResponse((string) $request->query->get('target'));
//                 ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHeader: Tainted HTTP header — possible header injection or open redirect
        }

        public function login(): RedirectResponse {
            return new RedirectResponse('/login?next=' . urlencode((string) $_GET['next']));
        }

        public function install(Request $request): RedirectResponse {
            return new RedirectResponse($request->getBasePath() . '/install.php');
        }

        public function home(): RedirectResponse {
            return $this->redirect('/home');
        }
    }
}
