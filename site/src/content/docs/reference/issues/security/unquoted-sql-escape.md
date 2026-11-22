---
title: UnquotedSqlEscape
code: MIR0846
description: "A quote-escaping function's result is placed in SQL text outside quotes, where it escapes nothing."
sidebar:
  hidden: true
  order: 846
---

`addslashes()`, `mysqli_real_escape_string()`, `$mysqli->real_escape_string()`, `pg_escape_string()`, WordPress's `esc_sql()` and similar functions only escape quote characters and backslashes. That makes a value safe between quotes, but a value placed straight after `=`, `(`, `,`, a comparison or a keyword such as `WHERE` or `LIMIT` needs no quote to break out: `1 OR 1=1` passes through unchanged. Reported for request data escaped this way, or a variable assigned it, in a string whose literal text reads as SQL.

## Example

```php
<?php
$id = mysqli_real_escape_string($db, $_POST['id']);
mysqli_query($db, "SELECT * FROM users WHERE user_id = $id"); // UnquotedSqlEscape
```

## How to fix

Use a prepared statement with a bound parameter. For a number, cast it with `(int)` instead of escaping it; otherwise quote the escaped value: `"... WHERE user_id = '$id'"`.
