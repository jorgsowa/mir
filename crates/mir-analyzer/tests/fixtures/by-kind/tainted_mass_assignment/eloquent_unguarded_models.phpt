===description===
Every request field handed to an Eloquent method that fills attributes lets the client set any
column, such as `is_admin`: `create()`, `fill()`, `update()` and `make()` on a model whose
`$guarded` is empty and that lists no `$fillable`, `forceFill()` and `forceCreate()` on any
model, and a query builder's `update()`, which never consults the model's guard. Picked fields
(`only()`, `validated()`, one key) and guarded models aren't reported.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedMethodCall errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Symfony\Component\HttpFoundation {
    class Request {}
}

namespace Illuminate\Http {
    class Request extends \Symfony\Component\HttpFoundation\Request {
        public function all(mixed $keys = null): array { return []; }
        public function input(?string $key = null, mixed $default = null): mixed { return null; }
        public function only(array $keys): array { return []; }
        public function except(array $keys): array { return []; }
        public function validated(): array { return []; }
    }
}

namespace Illuminate\Database\Query {
    class Builder {
        public function update(array $values): int { return 0; }
    }
}

namespace Illuminate\Database\Eloquent {
    /** @mixin \Illuminate\Database\Query\Builder */
    class Builder {
        /** @return $this */
        public function where(mixed $column, mixed $value = null) { return $this; }
        public function __call(string $method, array $parameters): mixed { return $this; }
    }
    abstract class Model {
        protected $fillable = [];
//      ^^^^^^^^^^^^^^^^^^^^^^^^ MissingPropertyType: Property Illuminate\Database\Eloquent\Model::$fillable has no type annotation
        protected $guarded = ['*'];
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^ MissingPropertyType: Property Illuminate\Database\Eloquent\Model::$guarded has no type annotation
        public function fill(array $attributes): static { return $this; }
        public function forceFill(array $attributes): static { return $this; }
        public function update(array $attributes = []): bool { return true; }
        public static function __callStatic($method, $parameters) {
            return (new Builder())->$method(...$parameters);
        }
    }
}

namespace App\Models {
    use Illuminate\Database\Eloquent\Model;

    class Post extends Model {
        protected $guarded = [];
    }

    class User extends Model {
        protected $fillable = ['name', 'email'];
    }

    class Comment extends Model {
        protected $guarded = [];
        protected $fillable = ['body'];
    }
}

namespace App\Http\Controllers {
    use App\Models\{Comment, Post, User};
    use Illuminate\Http\Request;

    class PostController {
        public function store(Request $request): void {
            Post::create($request->all());
//          ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedMassAssignment: Tainted model attributes — user input chooses what gets overwritten (mass assignment)
            $data = $request->except(['_token']);
            Post::create($data);
//          ^^^^^^^^^^^^^^^^^^^ TaintedMassAssignment: Tainted model attributes — user input chooses what gets overwritten (mass assignment)
            (new Post())->fill($request->input());
//          ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedMassAssignment: Tainted model attributes — user input chooses what gets overwritten (mass assignment)
            Post::where('id', 1)->update($request->all());
//          ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedMassAssignment: Tainted model attributes — user input chooses what gets overwritten (mass assignment)
            Post::firstOrCreate(['slug' => 'a'], $_POST);
//          ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedMassAssignment: Tainted model attributes — user input chooses what gets overwritten (mass assignment)
        }

        public function forced(Request $request, User $user): void {
            $user->forceFill($request->all());
//          ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedMassAssignment: Tainted model attributes — user input chooses what gets overwritten (mass assignment)
        }

        public function safe(Request $request, User $user, Post $post): void {
            User::create($request->all());
            $user->update($request->all());
            Comment::create($request->all());
            Post::create($request->only(['title']));
            Post::create($request->validated());
            $post->update(['title' => $request->input('title')]);
        }
    }
}
