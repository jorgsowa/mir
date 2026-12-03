===description===
`foreach` over an object of the program's own `Iterator` yields what its `current()` returns, and
over an `IteratorAggregate` what the iterator from `getIterator()` holds. An iterator over
literals stays clean.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedReturnStatement errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
/** @implements IteratorAggregate<string, mixed> */
final class Query implements IteratorAggregate {
    public function getIterator(): Iterator {
        return new ArrayIterator($_GET);
    }
}

/** @implements IteratorAggregate<int, string> */
final class Colors implements IteratorAggregate {
    public function getIterator(): Iterator {
        return new ArrayIterator(['red', 'green']);
    }
}

/** @implements Iterator<int, string> */
final class Once implements Iterator {
    private int $i = 0;
    public function current(): string { return (string) $_GET['a']; }
    public function key(): int { return $this->i; }
    public function next(): void { $this->i++; }
    public function rewind(): void { $this->i = 0; }
    public function valid(): bool { return $this->i < 1; }
}

function aggregate(): void {
    foreach (new Query() as $value) {
        echo $value;
//      ^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }
    $query = new Query();
    foreach ($query as $value) {
        echo $value;
//      ^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }
    foreach (new Colors() as $color) {
        echo $color;
    }
}

function iterator(): void {
    foreach (new Once() as $value) {
        echo $value;
//      ^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }
}
