---
title: TaintedHtml
code: MIR0801
description: User-controlled input reaches an HTML output sink without sanitization.
sidebar:
  hidden: true
  order: 1
---

User-controlled input reaches an HTML output sink without sanitization, creating a cross-site scripting (XSS) risk. Output sinks include `fwrite()` and `fputs()` to a handle `fopen('php://output')` opened. The content of a Symfony `new Response()` built from request data counts as output, unless its headers set a `Content-Type` such as `application/json` or `text/plain`. So does request data in a Blade `{!! … !!}` echo of a `.blade.php` file, and request data wrapped directly in Twig's `Markup`, Laravel's `HtmlString` or Drupal's `Markup::create()`, which templates print without escaping. Controller action parameters the router fills from the URL are user input too: string or untyped parameters of a `#[Route]` method, of a Symfony, Laravel or Drupal base controller, or of a `*Controller` method that also takes the request.

## Example

```php
<?php
echo $_GET['name']; // raw user input written to HTML
```

## How to fix

Escape output with `htmlspecialchars()` before writing to HTML. Framework helpers count too: Drupal's `Xss::filter()`, `Xss::filterAdmin()`, `Html::escape()` and `UrlHelper::filterBadProtocol()`, Symfony's `HtmlSanitizerInterface::sanitize()`, Laminas' `Escaper`, HTML Purifier and mews/purifier's `Purifier::clean()`. So do WordPress's `esc_html()`, `esc_attr()`, `esc_url()`, `esc_textarea()`, `esc_js()`, `wp_kses()` and `wp_kses_post()`; `esc_url_raw()` doesn't encode quotes, so it doesn't count.

```php
<?php
echo htmlspecialchars($_GET['name'], ENT_QUOTES, 'UTF-8');
```
