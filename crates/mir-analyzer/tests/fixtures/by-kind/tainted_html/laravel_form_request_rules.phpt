===description===
A Laravel form request is validated before the action runs: `validated()` returns the keys its
`rules()` lists, each safe for the kinds its rules exclude, and reading those keys from the
request is safe too. `Rule::in()` restricts a key like `in:`. A validator from
`Validator::make()` does the same for `validate()` and `validated()`. Keys whose rules don't
restrict characters stay tainted, as does a form request whose rules aren't one literal array.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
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
        public function input(?string $key = null, mixed $default = null): mixed { return $default; }
        public function all(): array { return []; }
    }
}

namespace Illuminate\Foundation\Http {
    abstract class FormRequest extends \Illuminate\Http\Request {
        /** @return array<string, mixed> */
        public function validated(?string $key = null): mixed { return []; }
        public function rules(): array { return []; }
    }
}

namespace Illuminate\Validation {
    class Rule {
        public static function in(array $values): object { return new \stdClass(); }
    }
}

namespace Illuminate\Contracts\Validation {
    interface Validator {
        /** @return array<string, mixed> */
        public function validated(): array;
        public function fails(): bool;
    }
}

namespace Illuminate\Support\Facades {
    class Validator {
        public static function make(array $data, array $rules): \Illuminate\Contracts\Validation\Validator {
            throw new \LogicException();
        }
    }
}

namespace App\Http\Requests {
    use Illuminate\Foundation\Http\FormRequest;
    use Illuminate\Validation\Rule;

    final class StorePostRequest extends FormRequest {
        public function rules(): array {
            return [
                'id' => 'required|integer',
                'status' => ['required', Rule::in(['draft', 'published'])],
                'title' => 'required|string|max:255',
            ];
        }
    }

    final class SearchRequest extends FormRequest {
        public function rules(): array {
            $rules = ['page' => 'integer'];
            return $rules;
        }
    }
}

namespace App\Http\Controllers {
    use App\Http\Requests\SearchRequest;
    use App\Http\Requests\StorePostRequest;
    use Illuminate\Http\Request;
    use Illuminate\Support\Facades\Validator;

    final class PostController extends \Illuminate\Routing\Controller {
        public function store(StorePostRequest $request): void {
            $data = $request->validated();
            echo $data['id'];
            echo $data['status'];
            echo $data['title'];
//          ^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
            echo $request->input('id');
            echo $request->validated('status');
            echo $request->input('title');
//          ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        }

        public function search(SearchRequest $request): void {
            echo $request->input('page');
//          ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        }

        public function update(Request $request): void {
            $validator = Validator::make($request->all(), ['id' => 'integer', 'name' => 'string']);
            if ($validator->fails()) {
                return;
            }
            $data = $validator->validated();
            echo $data['id'];
            echo $data['name'];
//          ^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
            echo $request->input('id');
        }

        public function chained(Request $request): void {
            $data = Validator::make($request->all(), ['sort' => 'in:asc,desc', 'q' => 'string'])->validated();
            echo $data['sort'];
            echo $data['q'];
//          ^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        }
    }
}

namespace Illuminate\Routing {
    abstract class Controller {}
}
