---
title: TaintedUnserialize
code: MIR0814
description: User-controlled input reaches `unserialize()`.
sidebar:
  hidden: true
  order: 814
---

User-controlled input reaches the payload of `unserialize()`, letting an attacker instantiate classes and trigger their magic methods (PHP object injection). A value that matched its signature in `hash_equals()` isn't reported, nor used as a file path or outgoing URL: the signature is `hash_hmac()` with a key that isn't request data, or a signing function or method of the program's own (`$this->sign($payload)`). An unkeyed builtin such as `md5()` doesn't count.

## Example

```php
<?php
$prefs = unserialize($_COOKIE['prefs']); // TaintedUnserialize
```

## How to fix

Use `json_decode()` for untrusted data, or pass `['allowed_classes' => false]`.
