===description===
WP GDPR Compliance 1.4.3 saves a setting only for a user who can `manage_options`
(CVE-2018-19207). The vulnerable release is `wp_gdpr_compliance_save_setting_vulnerable.phpt`.
===config===
<mir>
  <issueHandlers>
    <MissingAuthorizationCheck errorLevel="warning"/>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function add_action(string $hook, mixed $callback): void {}
function update_option(string $name, mixed $value): bool { return true; }
function current_user_can(string $cap): bool { return false; }
function check_ajax_referer(string $action, string $query_arg): bool { return true; }
function esc_html(string $text): string { return $text; }
function wp_send_json(mixed $data): void {}

class Ajax {
    private static ?Ajax $instance = null;

    public static function getInstance(): Ajax {
        if (self::$instance === null) {
            self::$instance = new self();
        }
        return self::$instance;
    }

    public function processAction() {
        check_ajax_referer('wpgdprc', 'security');
        $output = array('message' => '', 'error' => '');
        $data = (isset($_POST['data']) && (is_array($_POST['data']) || is_string($_POST['data']))) ? $_POST['data'] : false;
        if (is_string($data)) {
            $data = json_decode(stripslashes($data), true);
        }
        $type = (isset($data['type']) && is_string($data['type'])) ? esc_html($data['type']) : false;
        switch ($type) {
            case 'save_setting':
                if (!current_user_can('manage_options')) {
                    break;
                }
                $option = (isset($data['option']) && is_string($data['option'])) ? esc_html($data['option']) : false;
                $value = (isset($data['value'])) ? $data['value'] : false;
                if ($option !== false) {
                    update_option($option, $value);
                }
                break;
        }
        wp_send_json($output);
    }
}

add_action('wp_ajax_wpgdprc_process_action', array(Ajax::getInstance(), 'processAction'));
add_action('wp_ajax_nopriv_wpgdprc_process_action', array(Ajax::getInstance(), 'processAction'));
