---
title: TaintedInclude
code: MIR0812
description: User-controlled input picks the file that `include` or `require` loads.
sidebar:
  hidden: true
  order: 812
---

User-controlled input reaches the path of `include`, `include_once`, `require` or `require_once`, letting an attacker run any local (or remote) PHP file. A path that starts with a base directory (literal text other than `/`, or an untainted value such as `__DIR__`) and whose request parts were checked to hold no `..` isn't reported: `str_contains($p, '..')` or `strpos($p, '..') !== false` rejected, or `..` among the segments of `explode('/', $p)` in `in_array()` or `array_intersect()`. The check alone doesn't count, since an absolute path such as `/etc/passwd` holds no `..`.

## Example

```php
<?php
include $_GET['page'] . '.php'; // TaintedInclude
```

## How to fix

Map the input to a fixed list of files instead of building the path from it.
