===description===
Since Laravel 11 the application's base controller extends no framework class, so a
controller under `Http\Controllers` in a Laravel project is a route action holder by
its place: its public actions' string parameters come from the URL. Controllers
elsewhere still need a framework base, a `#[Route]` or a request parameter.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Illuminate\Http {
    class Request {}
}

namespace App\Http\Controllers {
    abstract class Controller {}

    final class PostController extends Controller {
        public function show(string $id): void {
            echo "Post $id";
//          ^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        }

        public function page(int $page): void {
            echo $page;
        }

        private function helper(string $slug): void {
            echo $slug;
        }
    }
}

namespace App\Services {
    final class ReportController {
        public function show(string $id): void {
            echo $id;
        }
    }
}
