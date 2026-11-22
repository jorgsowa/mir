---
title: UnserializeGadget
code: MIR0821
description: "A magic method that runs on unserialized objects passes one of its properties to a dangerous call."
sidebar:
  hidden: true
  order: 821
---

Opt-in: enable it with an `<issueHandlers>` entry such as `<UnserializeGadget errorLevel="warning"/>`, or with `--audit deserialization`. `__destruct()`, `__wakeup()`, `__unserialize()` and `__toString()` run on objects `unserialize()` creates, with properties the payload chooses. A property reaching a file, shell, callback, `unserialize()`, network or SQL call there is a gadget that turns object injection into file deletion or code execution. So is a method call there on a property without a native type (`$this->cache->deleteAll()` with only a `@var` docblock): the payload puts any object in it, which pivots the chain to that class's method. A natively typed property limits the call to its type. `__call()` and `__callStatic()` calling a function their arguments name, `('\\' . $name)(...$args)`, reach any function.

## Example

```php
<?php
final class TempFile {
    private string $path;
    public function __destruct() {
        unlink($this->path); // UnserializeGadget
    }
}
```

## How to fix

Keep side effects out of these magic methods, validate the property first, or block unserialization with `__unserialize()` throwing or `allowed_classes` at every `unserialize()` call.
