===description===
Data a Laravel controller passes to a Blade view reaches its raw `{!! !!}` echoes: through
`view()` with an array or `compact()`, `view()->with()`, a `@foreach` over it, and an
`@include` with its own data. Escaped `{{ }}` echoes and escaped data stay unreported. The report
is on the render call and names the template line.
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
function e(mixed $value): string { return ''; }
===file:vendor/laravel/framework/classes.php===
<?php
namespace Symfony\Component\HttpFoundation {
    class Request {}
}

namespace Illuminate\Http {
    class Request extends \Symfony\Component\HttpFoundation\Request {
        public function input(?string $key = null): mixed { return null; }
    }
}

namespace Illuminate\Contracts\View {
    interface View {
        public function with(string|array $key, mixed $value = null): static;
    }
}
===file:app/Http/Controllers/PostController.php===
<?php
namespace App\Http\Controllers;

use Illuminate\Contracts\View\View;
use Illuminate\Http\Request;

final class PostController {
    public function show(Request $request): View {
        return view('posts.show', ['body' => $request->input('body'), 'title' => $request->input('title')]);
//             ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }

    public function escaped(Request $request): View {
        return view('posts.show', ['body' => e($request->input('body')), 'title' => $request->input('title')]);
    }

    public function comments(Request $request): View {
        $comments = $request->input('comments');
        return view('posts.comments', compact('comments'));
//             ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }

    public function page(Request $request): View {
        return view('page', ['note' => $request->input('note')]);
//             ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }

    public function chained(Request $request): View {
        return view('posts.show')->with('body', $request->input('body'));
//             ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }

    public function missing(Request $request): View {
        return view('posts.missing', ['body' => $request->input('body')]);
    }
}
===file:resources/views/posts/show.blade.php===
<h1>{{ $title }}</h1>
<div>{!! $body !!}</div>
===file:resources/views/posts/comments.blade.php===
@foreach ($comments as $comment)
    <p>{!! $comment !!}</p>
@endforeach
===file:resources/views/page.blade.php===
{{-- {!! $note !!} is commented out here --}}
@include('partials.note', ['text' => $note])
===file:resources/views/partials/note.blade.php===
<aside>{!! $text !!}</aside>
