===description===
WordPress validates and sanitizes the request parameters a REST route's `args` schema
lists before it calls the handler: a `type` of integer, number or boolean, an `enum`, a
validated format or a known `sanitize_callback` limits what the handler reads under that
key. Other keys, a handler registered elsewhere without the schema, a schema whose
`sanitize_callback` is unknown, and one a subclass may override keep the request's taint.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingClosureReturnType errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <MixedArrayOffset errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
class WP_REST_Request implements ArrayAccess {
    /** @var array<string, mixed> */
    private array $params = [];
    public function get_param(string $key): mixed { return $this->params[$key] ?? null; }
    public function offsetExists(mixed $offset): bool { return isset($this->params[$offset]); }
    public function offsetGet(mixed $offset): mixed { return $this->params[$offset] ?? null; }
    public function offsetSet(mixed $offset, mixed $value): void { $this->params[$offset] = $value; }
    public function offsetUnset(mixed $offset): void { unset($this->params[$offset]); }
}
function register_rest_route(string $namespace, string $route, array $args = [], bool $override = false): bool { return true; }
function add_action(string $hook, callable $callback): void {}
function my_sanitize(mixed $value): mixed { return $value; }

final class Items_Controller {
    public function register_routes(): void {
        $read_args = array(
            'context' => array('type' => 'string', 'enum' => array('view', 'edit')),
            'search'  => array('type' => 'string'),
        );
        register_rest_route(
            'my/v1',
            '/items/(?P<id>[\d]+)',
            array(
                'args' => array(
                    'id' => array('type' => 'integer'),
                ),
                array(
                    'methods'  => 'GET',
                    'callback' => array($this, 'get_item'),
                    'args'     => $read_args,
                ),
                array(
                    'methods'  => 'POST',
                    'callback' => array($this, 'update_item'),
                    'args'     => $this->get_update_args(),
                ),
            )
        );
        register_rest_route('my/v1', '/other', array(
            'methods'  => 'GET',
            'callback' => array($this, 'get_other'),
            'args'     => array(
                'url'  => array('type' => 'string', 'format' => 'uri'),
                'slug' => array('sanitize_callback' => 'sanitize_key'),
                'mine' => array('type' => 'integer', 'sanitize_callback' => 'my_sanitize'),
                'ids'  => array('type' => 'array', 'items' => array('type' => 'integer')),
            ),
        ));
    }

    private function get_update_args(): array {
        return array(
            'id'    => array('type' => 'string'),
            'title' => array('type' => 'string', 'sanitize_callback' => 'sanitize_text_field'),
        );
    }

    public function get_item(WP_REST_Request $request): void {
        echo $request['id'];
        echo $request->get_param('context');
        echo $request['search'];
//      ^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        echo $request['other'];
//      ^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }

    public function update_item(WP_REST_Request $request): void {
        echo $request['id'];
//      ^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        echo $request['title'];
    }

    public function get_other(WP_REST_Request $request): void {
        echo '<a href="' . $request['url'] . '">';
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        header('Location: ' . $request['url']);
        echo $request['slug'];
        echo $request['mine'];
//      ^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        echo $request['ids'][0];
    }

    public function unregistered(WP_REST_Request $request): void {
        echo $request['id'];
//      ^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }
}

class Base_Controller {
    public function register_routes(): void {
        register_rest_route('my/v1', '/base', array(
            'methods'  => 'GET',
            'callback' => array($this, 'get_items'),
            'args'     => $this->get_collection_params(),
        ));
    }

    public function get_collection_params(): array {
        return array('page' => array('type' => 'integer'));
    }

    public function get_items(WP_REST_Request $request): void {
        echo $request['page'];
//      ^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }
}

function my_items_handler(WP_REST_Request $request): void {
    echo $request->get_param('page');
    echo $request->get_param('name');
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

add_action('rest_api_init', function () {
    register_rest_route('my/v1', '/list', array(
        'methods'  => 'GET',
        'callback' => 'my_items_handler',
        'args'     => array(
            'page' => array('sanitize_callback' => 'absint'),
            'name' => array('description' => 'No schema.'),
        ),
    ));
    register_rest_route('my/v1', '/closure', array(
        'methods'  => 'GET',
        'callback' => function (WP_REST_Request $request) {
            echo $request['n'];
            echo $request['s'];
//          ^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        },
        'args'     => array('n' => array('type' => 'number')),
    ));
});
