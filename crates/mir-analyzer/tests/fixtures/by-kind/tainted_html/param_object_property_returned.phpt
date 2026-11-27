===description===
A helper returning `$param->prop` gives back what the argument holds in that property only.
Known gaps: a sink inside a method called on a parameter object isn't reported at the caller
(`showRaw()`), and a getter called on one returns all the argument's properties (`title()`).
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <UnusedReturnValue errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
final class Req { public string $host = 'a'; public string $path = 'b'; }

function host(Req $r): string { return $r->host; }

function otherPropTainted(): void {
    $r = new Req();
    $r->path = (string) $_GET['p'];
    echo host($r);
}

function samePropTainted(): void {
    $r = new Req();
    $r->host = (string) $_GET['p'];
    echo host($r);
//  ^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function hostOf(Req $r): string { return host($r); }

function forwardedOtherProp(): void {
    $r = new Req();
    $r->path = (string) $_GET['p'];
    echo hostOf($r);
}

function forwardedSameProp(): void {
    $r = new Req();
    $r->host = (string) $_GET['p'];
    echo hostOf($r);
//  ^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

final class Page {
    public function __construct(private string $q, private string $title) {}
    public function raw(): void { echo $this->q; }
    public function getTitle(): string { return $this->title; }
}

function showRaw(Page $p): void { $p->raw(); }
function title(Page $p): string { return $p->getTitle(); }

function methodSink(): void {
    showRaw(new Page((string) $_GET['q'], 'x'));
}

function getter(): void {
    echo title(new Page((string) $_GET['q'], 'x'));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
