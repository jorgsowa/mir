---
title: TaintedFile
code: MIR0811
description: User-controlled input reaches a filesystem path.
sidebar:
  hidden: true
  order: 811
---

User-controlled input reaches the path argument of a filesystem function (`fopen()`, `file_get_contents()`, `file_put_contents()`, `unlink()`, `new SplFileObject()`, `ZipArchive::open()`/`extractTo()`, `DOMDocument::load()`, `XMLReader::open()`, `new Phar()`, `tempnam()`, `set_include_path()`, ...), letting an attacker read or write files outside the intended directory. Writing tainted *data* to a constant path is not reported, nor are existence and metadata checks (`file_exists()`, `is_file()`, `filesize()`) or file digests (`md5_file()`), which reveal only whether a file exists or its hash. A path that starts with a base directory (literal text other than `/`, or an untainted value such as `__DIR__`) and whose request parts were checked to hold no `..` isn't reported: `str_contains($p, '..')` or `strpos($p, '..') !== false` rejected, or `..` among the segments of `explode('/', $p)` in `in_array()` or `array_intersect()`. The check alone doesn't count, since an absolute path such as `/etc/passwd` holds no `..`.

## Example

```php
<?php
return file_get_contents($_GET['path']); // TaintedFile
```

## How to fix

Resolve the path with `realpath()` and reject it unless it is inside an allowed base directory, or reduce it to a file name with `basename()`.
