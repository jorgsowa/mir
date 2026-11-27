===description===
A helper returning `$param->prop` gives back what the argument holds in that property only. A
method called on a parameter object works on the argument's properties: its sinks are reported
at the caller when the property it reads is tainted, and a getter returns that property alone,
with or without a declared return type.
A parameter typed by an interface still passes all of its argument's properties. A
`string|Link` argument whose taint may be the string's alone doesn't taint the properties; a
decoded `array|object` still taints them all.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <InvalidArgument errorLevel="suppress"/>
    <MixedReturnStatement errorLevel="suppress"/>
    <PossiblyInvalidArgument errorLevel="suppress"/>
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
    public function untypedTitle() { return $this->title; }
}

function showRaw(Page $p): void { $p->raw(); }
function title(Page $p): string { return $p->getTitle(); }

function methodSink(): void {
    showRaw(new Page((string) $_GET['q'], 'x'));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function methodSinkOtherProp(): void {
    showRaw(new Page('x', (string) $_GET['t']));
}

function methodSinkClean(): void {
    $p = new Page('x', 'y');
    showRaw($p);
}

function getter(): void {
    echo title(new Page((string) $_GET['q'], 'x'));
}

function untypedTitle(Page $p) { return $p->untypedTitle(); }

function untypedGetter(): void {
    echo untypedTitle(new Page((string) $_GET['q'], 'x'));
}

function untypedGetterSameProp(): void {
    echo untypedTitle(new Page('x', (string) $_GET['t']));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function getterSameProp(): void {
    echo title(new Page('x', (string) $_GET['t']));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function wholeObjectToMethodSink(): void {
    showRaw(json_decode((string) $_GET['j']));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

interface Titled { public function getTitle(): string; }

final class Doc implements Titled {
    public function __construct(private string $q, private string $title) {}
    public function getTitle(): string { return $this->title; }
}

function titled(Titled $t): string { return $t->getTitle(); }

function interfaceGetter(): void {
    echo titled(new Doc((string) $_GET['q'], 'x'));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

final class Link {
    private string $label = '';
    public function __construct(private string $href = '') {}
    public function show(): void { echo $this->label; }
}

function bubble(Link $l): void { $l->show(); }

/** @return string|Link */
function makeLink(string $href, bool $object) { return $object ? new Link($href) : $href; }

function unionArgument(): void {
    $l = makeLink((string) $_GET['u'], true);
    bubble($l);
}

/** @return array|object */
function decoded(string $raw) { return json_decode($raw); }

function decodedUnion(): void {
    $d = decoded((string) $_GET['j']);
    showRaw($d);
//  ^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
