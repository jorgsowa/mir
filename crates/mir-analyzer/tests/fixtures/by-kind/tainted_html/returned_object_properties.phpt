===description===
An object a function or method builds from its arguments and returns keeps their taint in its properties: static factories, fluent `with*()` copies, `return $this` builders and the variables that hold their results. Sanitized or literal arguments leave the object clean.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
final class A {
    public function __construct(public string $v, public int $n = 0) {}
    public static function from(string $v): self { return new self($v); }
    public static function safe(string $v): self { return new self(htmlspecialchars($v)); }
    public static function num(string $v): self { return new self('x', (int) $v); }
    public function get(): string { return $this->v; }
    public function with(string $v): static { $c = clone $this; $c->v = $v; return $c; }
}

final class Q {
    private string $w = '';
    public function where(string $x): static { $this->w = $x; return $this; }
    public function sql(): string { return "SELECT * FROM t WHERE " . $this->w; }
    public function count(): int { return strlen($this->w); }
}

function mk(string $v): A { return new A($v); }

function factory(): void {
    echo A::from($_GET['x'])->v;
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function wrapper(): void {
    echo mk($_GET['x'])->v;
//  ^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function fluentCopy(A $a): void {
    echo $a->with($_GET['x'])->get();
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function builder(\mysqli $db): void {
    $db->query((new Q())->where($_GET['x'])->sql());
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
}

function heldResult(): void {
    $a = mk($_GET['x']);
    echo $a->get();
//  ^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function cleanArguments(A $a, \mysqli $db): void {
    echo A::from('lit')->v;
    echo A::safe($_GET['x'])->v;
    echo A::num($_GET['x'])->n;
    echo A::num($_GET['x'])->v;
    echo $a->with('lit')->get();
    echo (new Q())->where($_GET['x'])->count();
    $db->query((new Q())->where('lit')->sql());
}
