---
title: UntracedTaint
code: MIR0849
description: "Tainted data is passed to a call the analysis can't resolve, so no sink behind it is checked."
sidebar:
  hidden: true
  order: 849
---

Opt-in: enable it with `--audit taint-coverage`, or with an `<issueHandlers>` entry such as `<UntracedTaint errorLevel="warning"/>`.

Taint analysis finds a sink by the class of the object a method is called on, and follows a call into the function or method it resolves to. Where the analysis can't tell what is called, tainted data passed there goes unchecked: a SQL injection through `$db->query()` is missed when `$db` has no known type. This audit lists every such place, so a review can cover the flows the `Tainted*` checks can't see. Reported for tainted data passed to:

- a method called on a receiver of unknown type: an untyped parameter or property, a global with no known type, a variable assigned the result of a call with no return type, or an element of an untyped array;
- a method of a class that isn't in the analyzed code, or one only `__call()` answers;
- `$callback(...)` or `$class::method(...)` where the callable or class is unknown or a name chosen at runtime;
- a function that isn't defined in the analyzed code.

The message says where the type was lost, following a variable back to the call it was assigned from or the array a `foreach` iterates, and the trace shows where the data came from. Adding the missing type (a parameter or property type, a return type, `@var` or `@global`) or the missing dependency lets the `Tainted*` checks see the call.

## Example

```php
<?php
function find_post($db): array {
    return $db->query('SELECT * FROM posts WHERE id = ' . $_GET['id']); // UntracedTaint
}
```

## How to fix

Type the receiver, so the call resolves and its sinks are checked:

```php
function find_post(PDO $db): array {
    $stmt = $db->prepare('SELECT * FROM posts WHERE id = ?');
    $stmt->execute([$_GET['id']]);
    return $stmt->fetchAll();
}
```
