===description===
Request data a controller passes to a Blade view without literal keys (`$request->all()`)
reaches every variable of the view, so a raw `{!! !!}` echo of one is reported on the render
call even though the template is analyzed too. A source the template reads itself is reported
in the template only, not again on the call.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedReturnStatement errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file:vendor/laravel/framework/helpers.php===
<?php
/** @return \Illuminate\Contracts\View\View */
function view(?string $view = null, array $data = []): mixed { throw new \LogicException(); }
===file:vendor/laravel/framework/classes.php===
<?php
namespace Symfony\Component\HttpFoundation {
    class Request {}
}

namespace Illuminate\Http {
    class Request extends \Symfony\Component\HttpFoundation\Request {
        public function all(mixed $keys = null): array { return []; }
    }
}

namespace Illuminate\Contracts\View {
    interface View {}
}
===file:app/Http/Controllers/PostController.php===
<?php
namespace App\Http\Controllers;

use Illuminate\Contracts\View\View;
use Illuminate\Http\Request;

final class PostController {
    public function show(Request $request): View {
        return view('posts.show', $request->all());
//             ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }

    public function search(): View {
        return view('posts.search');
    }
}
===file:resources/views/posts/show.blade.php===
<div>{!! $body !!}</div>
===file:resources/views/posts/search.blade.php===
<p>{!! $_GET['q'] !!}</p>
// ^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
