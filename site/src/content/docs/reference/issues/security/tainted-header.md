---
title: TaintedHeader
code: MIR0805
description: User-controlled input reaches header() without validation.
sidebar:
  hidden: true
  order: 805
---

User-controlled input reaches `header()`, risking response splitting or an open redirect. A Symfony `RedirectResponse` or `AbstractController::redirect()` target that starts with request data is reported too, and so are mail headers, where a line break starts a new header or SMTP command: the `mail()` headers, Symfony Mime's `Email::to()`, `cc()`, `bcc()`, `from()`, `replyTo()`, `sender()`, `returnPath()` and `subject()` and `new Address()`, and Laravel's `Message::to()`, `cc()`, `bcc()`, `from()`, `replyTo()`, `sender()` and `subject()`.

## Example

```php
<?php
header('Location: ' . $_GET['next']); // TaintedHeader
```

## How to fix

Validate the value against an allowlist, or redirect only to known paths.

```php
<?php
$allowed = ['/home', '/account'];
header('Location: ' . (in_array($_GET['next'], $allowed, true) ? $_GET['next'] : '/home'));
```
