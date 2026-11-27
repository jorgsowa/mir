===description===
A sink inside a method called on a chain result sees the properties the chain carries:
`return $this` hops keep the receiver's, a method returning a fresh object doesn't. Known
miss: a method returning another object built from the receiver's property (`draft()`).
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
final class Builder {
    public function __construct(private string $body) {}
    public function to(): static { return $this; }
    public function send(): void { echo $this->body; }
    public function fresh(): static { return new static('x'); }
    public function draft(): Draft { return new Draft($this->body); }
}

final class Draft {
    public function __construct(private string $text) {}
    public function send(): void { echo $this->text; }
}

function chained(): void {
    $b = new Builder((string) $_GET['q']);
    $b->to()->send();
//  ^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function newRoot(): void {
    (new Builder((string) $_GET['q']))->to()->to()->send();
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function nullsafe(): void {
    $b = new Builder((string) $_GET['q']);
    $b?->to()->send();
//  ^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function fresh(): void {
    $b = new Builder((string) $_GET['q']);
    $b->fresh()->send();
}

function literal(): void {
    $b = new Builder('x');
    $b->to()->send();
}

function draft(): void {
    $b = new Builder((string) $_GET['q']);
    $b->draft()->send();
}
