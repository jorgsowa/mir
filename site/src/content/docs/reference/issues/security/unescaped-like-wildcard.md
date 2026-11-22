---
title: UnescapedLikeWildcard
code: MIR0845
description: "Request data is bound into a LIKE pattern without escaping its wildcards."
sidebar:
  hidden: true
  order: 845
---

A bound parameter can't break out of the SQL, but inside a `LIKE` pattern its own `%` and `_` are still wildcards. A search for `%` matches every row, which can expose records a prefix or substring search was meant to narrow down, and patterns such as `%_%_%_%_%` force slow scans (CWE-155). Reported for request data between literal `%` wildcards bound with Doctrine's `setParameter()`, `PDOStatement::bindValue()` or `bindParam()`, or passed to Laravel's `where()`, `orWhere()`, `having()` or `orHaving()` with a `like` operator, unless the value goes through `addcslashes()`, `str_replace()` or `strtr()` first.

## Example

```php
<?php
$qb->andWhere('u.name LIKE :q')
    ->setParameter('q', '%' . $request->query->get('q') . '%'); // UnescapedLikeWildcard
```

## How to fix

Escape `%`, `_` and the escape character itself before adding the wildcards.

```php
<?php
$qb->setParameter('q', '%' . addcslashes($request->query->get('q'), '%_\\') . '%');
```
