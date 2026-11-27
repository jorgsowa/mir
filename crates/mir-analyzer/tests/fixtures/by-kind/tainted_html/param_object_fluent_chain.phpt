===description===
A chain of a parameter object's own methods returning the same class (a `with*()` returning a
changed clone, or a setter returning `$this`) keeps each property apart: a property the chain
overwrites holds what it wrote, any other one what the argument holds there. Sinks and getters
at the end of the chain see only the property they read.
===config===
<mir>
  <issueHandlers>
    <MixedArrayAccess errorLevel="suppress"/>
    <UnusedReturnValue errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
final class Page {
    public function __construct(private string $q, private string $title) {}
    public function raw(): void { echo $this->q; }
    public function withQ(string $q): static { $c = clone $this; $c->q = $q; return $c; }
    public function withTitle(string $t): static { $c = clone $this; $c->title = $t; return $c; }
    public function setTitle(string $t): self { $this->title = $t; return $this; }
    public function q(): string { return $this->q; }
    public function getTitle(): string { return $this->title; }
}

function overwrittenQ(Page $p): string { return $p->withQ('safe')->q(); }
function keptTitle(Page $p): string { return $p->withQ('safe')->getTitle(); }
function passedTitle(Page $p, string $t): string { return $p->withTitle($t)->getTitle(); }
function setterTitle(Page $p): string { return $p->setTitle('safe')->getTitle(); }
function overwrittenSink(Page $p): void { $p->withQ('safe')->raw(); }
function keptSink(Page $p): void { $p->setTitle('x')->raw(); }

function overwritten(): void {
    echo overwrittenQ(new Page((string) $_GET['q'], 'x'));
}

function kept(): void {
    echo keptTitle(new Page('x', (string) $_GET['t']));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function keptOtherProp(): void {
    echo keptTitle(new Page((string) $_GET['q'], 'x'));
}

function passed(): void {
    echo passedTitle(new Page('x', 'y'), (string) $_GET['t']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function setterOverwrites(): void {
    echo setterTitle(new Page('x', (string) $_GET['t']));
    echo setterTitle(new Page((string) $_GET['q'], 'x'));
}

function sinkOverwritten(): void {
    overwrittenSink(new Page((string) $_GET['q'], 'x'));
}

function sinkKept(): void {
    keptSink(new Page((string) $_GET['q'], 'x'));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function inPlace(): void {
    $p = new Page((string) $_GET['q'], 'x');
    echo $p->withQ('safe')->q();
}
