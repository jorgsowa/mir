===description===
A name checked with `is_subclass_of()` or `is_a(..., true)` against a class written in the code
can only name a class of that type, so it's safe for every sink. A variable on the path where it's
falsy (`!$x`, `empty($x)`) is `null`, `''`, `'0'`, `0`, `false` or `[]`, and carries no payload, so
a value returned only checked when truthy stays clean.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedMethodCall errorLevel="suppress"/>
    <MixedReturnStatement errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
interface DeriverInterface {}

function deriverClass(mixed $definition): mixed {
    $class = null;
    if (is_array($definition) && isset($definition['deriver'])) {
        $class = $definition['deriver'];
    }
    if ($class) {
        if (!is_subclass_of($class, '\DeriverInterface')) {
            throw new \InvalidArgumentException('Not a deriver');
        }
    }
    return $class;
}

function deriver(mixed $definition): ?object {
    $class = deriverClass($definition);
    return $class ? new $class() : null;
}

function checkedWithIsA(string $class): object {
    if (!is_a($class, DeriverInterface::class, true)) {
        throw new \InvalidArgumentException('Not a deriver');
    }
    return new $class();
}

function unchecked(string $class): ?object {
    return $class ? new $class() : null;
}

function emptyBranch(string $name): void {
    if (empty($name)) {
        echo $name;
        return;
    }
    echo $name;
}

deriver($_GET['definition']);
checkedWithIsA($_GET['class']);
unchecked($_GET['class']);
//<^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
emptyBranch($_GET['name']);
//<^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
