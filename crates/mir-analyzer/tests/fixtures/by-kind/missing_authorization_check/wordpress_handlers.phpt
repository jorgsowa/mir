===description===
Opt-in. An AJAX or admin-post handler of logged-in users that changes options,
content, users, roles or files, directly or through the program's own functions
and methods, needs `current_user_can()` and a nonce check. A REST route for a
writing method needs a `permission_callback` other than `__return_true`.
A `nopriv` handler, which serves visitors who aren't logged in, is reported only
when it writes options, accounts, roles, plugins, themes or files. Read-only and
checked handlers aren't reported.
===config===
<mir>
  <issueHandlers>
    <MissingAuthorizationCheck errorLevel="warning"/>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingClosureReturnType errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function add_action(string $hook, mixed $callback): void {}
function register_rest_route(string $ns, string $route, array $args): void {}
function update_option(string $name, mixed $value): bool { return true; }
function get_option(string $name): mixed { return null; }
function current_user_can(string $cap): bool { return false; }
function check_ajax_referer(string $action): bool { return true; }
function wp_send_json(mixed $data): void {}
function wp_insert_post(array $post): int { return 1; }

function submit_testimonial(): void {
    wp_insert_post(['post_content' => $_POST['text'], 'post_status' => 'pending']);
}

function save_settings(): void {
    update_option('my_settings', $_POST['settings']);
}

function save_checked(): void {
    check_ajax_referer('save');
    if (!current_user_can('manage_options')) {
        return;
    }
    update_option('my_settings', $_POST['settings']);
}

function read_settings(): void {
    wp_send_json(get_option('my_settings'));
}

final class Plugin {
    public function register(): void {
        add_action('wp_ajax_save_settings', 'save_settings');
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ MissingAuthorizationCheck: save_settings() changes site state without a capability check (current_user_can()) or a nonce check — any logged-in user can trigger it
        add_action('wp_ajax_save_checked', 'save_checked');
        add_action('wp_ajax_read_settings', 'read_settings');
        add_action('wp_ajax_nopriv_save_settings', 'save_settings');
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ MissingAuthorizationCheck: save_settings() changes site state without a capability check (current_user_can()) — visitors who aren't logged in can trigger it
        add_action('wp_ajax_nopriv_submit_testimonial', 'submit_testimonial');
        add_action('wp_ajax_import', [$this, 'import']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ MissingAuthorizationCheck: Plugin::import() changes site state without a capability check (current_user_can()) — any logged-in user can trigger it
        add_action('admin_post_reset', function (): void {
//      ^ +2:10 MissingAuthorizationCheck: closure changes site state without a capability check (current_user_can()) or a nonce check — any logged-in user can trigger it
            $this->store([]);
        });
        register_rest_route('my/v1', '/settings', [
//      ^ +4:10 MissingAuthorizationCheck: Plugin::store_request() changes site state without a permission_callback that checks a capability — anyone can trigger it
            'methods' => 'POST',
            'callback' => [$this, 'store_request'],
            'permission_callback' => '__return_true',
        ]);
        register_rest_route('my/v1', '/settings', [
            'methods' => 'GET',
            'callback' => 'read_settings',
        ]);
        register_rest_route('my/v1', '/guarded', [
            'methods' => 'POST',
            'callback' => [$this, 'store_request'],
            'permission_callback' => fn () => current_user_can('manage_options'),
        ]);
    }

    public function import(): void {
        check_ajax_referer('import');
        $this->store((array) $_POST['data']);
    }

    public function store_request($request): void {
        $this->store((array) $request);
    }

    private function store(array $data): void {
        update_option('my_data', $data);
    }
}

final class Settings_Ajax {
    private static ?Settings_Ajax $instance = null;

    /** @return null|Settings_Ajax */
    public static function getInstance() {
        if (self::$instance === null) {
            self::$instance = new self();
        }
        return self::$instance;
    }

    public function save(): void {
        check_ajax_referer('save');
        update_option((string) $_POST['option'], $_POST['value']);
    }
}

add_action('wp_ajax_nopriv_settings_save', array(Settings_Ajax::getInstance(), 'save'));
//<^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ MissingAuthorizationCheck: Settings_Ajax::save() changes site state without a capability check (current_user_can()) — visitors who aren't logged in can trigger it
