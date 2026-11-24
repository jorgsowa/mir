---
title: InsufficientHtmlEscape
code: MIR0847
description: "An HTML-escaping function's result is placed where it doesn't stop markup or script."
sidebar:
  hidden: true
  order: 847
---

`htmlspecialchars()` and `htmlentities()` make a value safe as element text, and with `ENT_QUOTES` (the default since PHP 8.1) inside a quoted attribute. Other places need more:

- an attribute quoted with a quote the escaper leaves raw: `strip_tags()` and `ENT_NOQUOTES` keep both quotes, `ENT_COMPAT` keeps `'`;
- an unquoted attribute value, which a space ends;
- an event handler attribute (`onclick`), whose value the browser decodes before running it as script.

Reported for request data escaped this way, or a variable assigned it, in a string whose literal text opens such an attribute.

## Example

```php
<?php
$name = htmlspecialchars($_GET['name'], ENT_NOQUOTES);
echo "<input value=\"$name\">"; // InsufficientHtmlEscape
echo '<b onclick="go(\'' . htmlspecialchars($_GET['id']) . '\')">go</b>'; // InsufficientHtmlEscape
```

## How to fix

Quote every attribute and escape with `ENT_QUOTES`. Pass data to script through `json_encode()` with `JSON_HEX_TAG | JSON_HEX_QUOT | JSON_HEX_APOS | JSON_HEX_AMP` into a `data-` attribute or script block.
