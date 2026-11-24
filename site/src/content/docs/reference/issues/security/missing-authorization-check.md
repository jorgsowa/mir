---
title: MissingAuthorizationCheck
code: MIR0848
description: "A WordPress AJAX, admin-post or REST handler changes site state without checking who asks."
sidebar:
  hidden: true
  order: 848
---

Opt-in: enable it with `--audit access-control`, or with an `<issueHandlers>` entry such as `<MissingAuthorizationCheck errorLevel="warning"/>`.

Every logged-in user, a subscriber included, can call a `wp_ajax_*` or `admin_post_*` hook, and anyone can call a `wp_ajax_nopriv_*` hook or a REST route. Most WordPress plugin advisories are a handler that changes state without checking the caller. Reported for:

- a `wp_ajax_*` or `admin_post_*` handler that changes options, content, users, roles, the database or files with no `current_user_can()` check, or with no nonce check (`check_ajax_referer()`, `check_admin_referer()`, `wp_verify_nonce()`), which makes it a cross-site request forgery;
- a `wp_ajax_nopriv_*` or `admin_post_nopriv_*` handler that writes options, accounts, roles, plugins, themes or files without a capability check;
- a `register_rest_route()` endpoint for a writing method (`POST`, `PUT`, `PATCH`, `DELETE`, `WP_REST_Server::CREATABLE` and the like) with no `permission_callback`, or `'__return_true'`, whose callback changes state.

The handler's own body and the program's functions and methods it calls, two calls deep, are checked. `is_admin()` is no capability check: it holds for every `admin-ajax.php` request.

## Example

```php
<?php
function my_save_settings(): void {
    update_option('my_settings', $_POST['settings']);
}
add_action('wp_ajax_my_save_settings', 'my_save_settings'); // MissingAuthorizationCheck
```

## How to fix

Check the nonce and the capability the change needs before making it:

```php
function my_save_settings(): void {
    check_ajax_referer('my_save_settings');
    if (!current_user_can('manage_options')) {
        wp_send_json_error(null, 403);
    }
    update_option('my_settings', sanitize_text_field(wp_unslash($_POST['settings'])));
}
```

For a REST route, give `permission_callback` a function that checks the capability.
