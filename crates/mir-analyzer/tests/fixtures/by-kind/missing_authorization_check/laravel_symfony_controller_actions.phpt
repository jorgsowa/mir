===description===
Opt-in. A Laravel or Symfony controller action that changes a record the URL selects (a
route-bound model or entity, or one loaded by a route parameter) needs an authorization
check: `$this->authorize()`, `Gate`, `can()`, `denyAccessUnlessGranted()`, `#[IsGranted]`,
a form request whose `authorize()` does more than return true, or middleware the
constructor registers. Laravel 11+ controllers under `Http\Controllers` count without a framework base.
An action that reads the current user is taken to scope the record
to them; actions that only create or read records aren't reported, nor are counter bumps
(`increment()`) or changes to the signed-in user a `#[CurrentUser]` parameter injects. A route
key typed `int` selects a record like a string one.
===config===
<mir>
  <issueHandlers>
    <MissingAuthorizationCheck errorLevel="warning"/>
    <MixedArgument errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedMethodCall errorLevel="suppress"/>
    <MixedPropertyAssignment errorLevel="suppress"/>
    <MixedPropertyFetch errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Illuminate\Database\Eloquent {
    abstract class Model {
        public function save(): bool { return true; }
        public function delete(): bool { return true; }
        public function increment(string $column, int $amount = 1): int { return 0; }
        public static function findOrFail(mixed $id): static { return new static(); }
    }
}

namespace Illuminate\Routing {
    abstract class Controller {
        public function middleware(string $middleware): void {}
        public function authorize(string $ability, mixed $arguments = []): void {}
    }
}

namespace Illuminate\Http {
    class Request {
        public function user(): mixed { return null; }
    }
}

namespace Illuminate\Foundation\Http {
    abstract class FormRequest extends \Illuminate\Http\Request {
        public function authorize(): bool { return true; }
    }
}

namespace Symfony\Bundle\FrameworkBundle\Controller {
    abstract class AbstractController {
        protected function denyAccessUnlessGranted(mixed $attribute, mixed $subject = null): void {}
    }
}

namespace Symfony\Component\Routing\Attribute {
    #[\Attribute]
    class Route { public function __construct(string $path = '') {} }
}

namespace Symfony\Component\Security\Http\Attribute {
    #[\Attribute]
    class IsGranted { public function __construct(mixed $attribute) {} }
    #[\Attribute]
    class CurrentUser {}
}

namespace App\Models {
    class Post extends \Illuminate\Database\Eloquent\Model {
        public string $title = '';
        public int $user_id = 0;
    }
}

namespace App\Entity {
    class Comment {}
    class User {
        public function setName(string $name): void {}
    }
}

namespace App\Http\Requests {
    class UpdatePostRequest extends \Illuminate\Foundation\Http\FormRequest {
        public function authorize(): bool { return $this->user() !== null; }
    }
}

namespace App\Http\Controllers {
    use App\Http\Requests\UpdatePostRequest;
    use App\Models\Post;
    use Illuminate\Http\Request;
    use Illuminate\Routing\Controller;

    class PostController extends Controller {
        public function update(Request $request, string $id): void {
//                      ^^^^^^ MissingAuthorizationCheck: App\Http\Controllers\PostController::update() changes site state without an authorization check ($this->authorize(), a policy, can middleware or #[IsGranted]) for the record the URL selects — any user who can reach the route can trigger it
            $post = Post::findOrFail($id);
            $post->title = 'x';
            $post->save();
        }

        public function destroy(Post $post): void {
//                      ^^^^^^^ MissingAuthorizationCheck: App\Http\Controllers\PostController::destroy() changes site state without an authorization check ($this->authorize(), a policy, can middleware or #[IsGranted]) for the record the URL selects — any user who can reach the route can trigger it
            $post->delete();
        }

        public function authorized(Post $post): void {
            $this->authorize('delete', $post);
            $post->delete();
        }

        public function owned(Request $request, string $id): void {
            $post = Post::findOrFail($id);
            if ($post->user_id !== $request->user()->id) {
                return;
            }
            $post->delete();
        }

        public function viaFormRequest(UpdatePostRequest $request, Post $post): void {
            $post->save();
        }

        public function show(Post $post): string {
            $post->increment('views');
            return $post->title;
        }

        public function rename(Request $request, int $id): void {
//                      ^^^^^^ MissingAuthorizationCheck: App\Http\Controllers\PostController::rename() changes site state without an authorization check ($this->authorize(), a policy, can middleware or #[IsGranted]) for the record the URL selects — any user who can reach the route can trigger it
            $post = Post::findOrFail($id);
            $post->title = 'x';
            $post->save();
        }

        public function store(Request $request): void {
            (new Post())->save();
        }
    }

    class AdminPostController extends Controller {
        public function __construct() {
            $this->middleware('can:manage-posts');
        }

        public function destroy(Post $post): void {
            $post->delete();
        }
    }

    // Laravel 11+: the application's controllers extend no framework class.
    class ArticleController {
        public function destroy(Post $post): void {
//                      ^^^^^^^ MissingAuthorizationCheck: App\Http\Controllers\ArticleController::destroy() changes site state without an authorization check ($this->authorize(), a policy, can middleware or #[IsGranted]) for the record the URL selects — any user who can reach the route can trigger it
            $post->delete();
        }
    }
}

namespace App\Controller {
    use App\Entity\Comment;
    use Symfony\Bundle\FrameworkBundle\Controller\AbstractController;
    use Symfony\Component\Routing\Attribute\Route;
    use App\Entity\User;
    use Symfony\Component\Security\Http\Attribute\{CurrentUser, IsGranted};

    interface EntityManager {
        public function remove(object $entity): void;
        public function flush(): void;
    }

    class CommentController extends AbstractController {
        public function __construct(private EntityManager $em) {}

        #[Route('/comment/{id}/delete')]
        public function delete(Comment $comment): void {
//                      ^^^^^^ MissingAuthorizationCheck: App\Controller\CommentController::delete() changes site state without an authorization check ($this->authorize(), a policy, can middleware or #[IsGranted]) for the record the URL selects — any user who can reach the route can trigger it
            $this->em->remove($comment);
            $this->em->flush();
        }

        #[Route('/comment/{id}/remove')]
        #[IsGranted('ROLE_ADMIN')]
        public function remove(Comment $comment): void {
            $this->em->remove($comment);
            $this->em->flush();
        }

        #[Route('/profile')]
        public function profile(#[CurrentUser] User $user): void {
            $user->setName('x');
            $this->em->flush();
        }

        #[Route('/comment/{id}/hide')]
        public function hide(Comment $comment): void {
            $this->denyAccessUnlessGranted('edit', $comment);
            $this->em->flush();
        }
    }
}
