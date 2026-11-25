===description===
With `taintStored`, a model a controller passes to a Blade view is stored data, so printing its
attributes raw is reported on the render call. A session value the template reads itself is
reported in the template, not again on the call.
===config===
<mir taintStored="true">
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
function session(?string $key = null): mixed { return null; }
===file:vendor/laravel/framework/classes.php===
<?php
namespace Illuminate\Contracts\View {
    interface View {}
}

namespace Illuminate\Database\Eloquent {
    abstract class Model {
        public function __get(string $key): mixed { return null; }
    }
}
===file:app/Models/Post.php===
<?php
namespace App\Models;

final class Post extends \Illuminate\Database\Eloquent\Model {}
===file:app/Http/Controllers/PostController.php===
<?php
namespace App\Http\Controllers;

use App\Models\Post;
use Illuminate\Contracts\View\View;

final class PostController {
    public function show(Post $post): View {
        return view('post', compact('post'));
//             ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }

    public function flash(): View {
        return view('flash');
    }
}
===file:resources/views/post.blade.php===
<article>{!! $post->body !!}</article>
===file:resources/views/flash.blade.php===
<div>{!! session('status') !!}</div>
//   ^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
