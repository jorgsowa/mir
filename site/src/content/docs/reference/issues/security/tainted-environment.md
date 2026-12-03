---
title: TaintedEnvironment
code: MIR0844
description: "Request data is written to the process environment."
sidebar:
  hidden: true
  order: 844
---

Frameworks read their environment and debug mode from `APP_ENV` and `APP_DEBUG` in `$_SERVER`, `$_ENV` or `getenv()`. Request data written there lets the client switch a production app into debug mode, which exposes stack traces, configuration and profilers, and a variable such as `LD_PRELOAD` passed on to a program PHP runs loads the client's library (CWE-454). Reported for tainted data passed to `putenv()`, the option or value of `ini_set()` (which can redirect `include_path` or `error_log`), request data assigned to a literal `$_ENV` key or a `$_SERVER` key the client doesn't already control (not `REQUEST_URI`, `PATH_INFO` or an `HTTP_` header), and `@taint-sink environment` parameters.

## Example

```php
<?php
$_SERVER['APP_ENV'] = $_GET['env']; // TaintedEnvironment
```

## How to fix

Read the environment from configuration or the real process environment, never from the request. A CLI front controller that reads `--env` from `$_SERVER['argv']` should check `PHP_SAPI === 'cli'` first: with `register_argc_argv` on, a web request's query string fills `argv`.
