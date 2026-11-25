===description===
A member a class doesn't declare is read through its magic method: `__get` for a
property, `__call` and `__callStatic` for a method, and `offsetGet()` for `$obj[$k]`.
Request data those return is tainted; a declared property is read as itself.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedArrayOffset errorLevel="suppress"/>
    <MixedReturnStatement errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
class Input {
    public string $title = 'fixed';

    public function __get(string $name): mixed { return $_GET[$name] ?? null; }
    public function __call(string $name, array $args): mixed { return $_POST[$name] ?? null; }
    public static function __callStatic(string $name, array $args): mixed { return $_COOKIE[$name] ?? null; }
}

/** @implements ArrayAccess<string, mixed> */
class Bag implements ArrayAccess {
    public function offsetGet(mixed $offset): mixed { return $_GET[$offset]; }
    public function offsetExists(mixed $offset): bool { return true; }
    public function offsetSet(mixed $offset, mixed $value): void {}
    public function offsetUnset(mixed $offset): void {}
}

function show(Input $input, Bag $bag): void {
    echo $input->name;
//  ^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo $input->value();
//  ^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo Input::remembered();
//  ^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo $bag['q'];
//  ^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo $input->title;
}
