---
title: TaintedRegex
code: MIR0843
description: "Request data is compiled as part of a regular expression."
sidebar:
  hidden: true
  order: 843
---

A pattern built from request data can hold nested quantifiers such as `(a+)+$` that backtrack for minutes on a short subject (ReDoS, CWE-1333), or change what the pattern matches (CWE-625). Reported when the pattern of `preg_match()`, `preg_match_all()`, `preg_replace()`, `preg_replace_callback()`, `preg_filter()`, `preg_split()` or `preg_grep()` is request data, or has a part that is: a piece of a concatenation, an interpolated string or `sprintf()` arguments. A part quoted with `preg_quote()`, directly or through a variable, isn't reported. A pattern parameter isn't reported at callers.

## Example

```php
<?php
$term = $_GET['q'];
preg_replace('/(' . $term . ')/i', '<b>$1</b>', $text); // TaintedRegex
```

## How to fix

Quote the value with `preg_quote()`, passing the pattern's delimiter.

```php
<?php
preg_replace('/(' . preg_quote($_GET['q'], '/') . ')/i', '<b>$1</b>', $text);
```
