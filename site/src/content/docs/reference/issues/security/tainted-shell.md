---
title: TaintedShell
code: MIR0803
description: User-controlled input reaches a shell execution sink without escaping.
sidebar:
  hidden: true
  order: 3
---

User-controlled input reaches a shell execution sink without escaping, creating a command injection risk. Symfony's `Process::fromShellCommandline()` is a shell sink too.

## Example

```php
<?php
system('convert ' . $_POST['file']); // injection risk
```

## How to fix

Use `escapeshellarg()` on any user-supplied values before passing them to shell functions.

```php
<?php
system('convert ' . escapeshellarg($_POST['file']));
```
