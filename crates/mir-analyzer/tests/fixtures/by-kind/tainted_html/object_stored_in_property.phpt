===description===
An object stored in another object's property carries the taint its own properties hold, read
back directly, through a copy or by a callee.
===config===
<mir>
  <issueHandlers>
    <MixedArrayAccess errorLevel="suppress"/>
    <PossiblyNullPropertyFetch errorLevel="suppress"/>
    <UnusedReturnValue errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
final class Payload { public string $data = ''; }
final class Envelope { public ?Payload $payload = null; public string $note = ''; }

function direct(): void {
    $p = new Payload();
    $p->data = (string) $_GET['x'];
    $e = new Envelope();
    $e->payload = $p;
    echo $e->payload->data;
//  ^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function copied(): void {
    $p = new Payload();
    $p->data = (string) $_GET['x'];
    $e = new Envelope();
    $e->payload = $p;
    $q = $e->payload;
    echo $q->data;
//  ^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function show(Envelope $e): void { echo $e->payload->data; }

function inCallee(): void {
    $p = new Payload();
    $p->data = (string) $_GET['x'];
    $e = new Envelope();
    $e->payload = $p;
    show($e);
//  ^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function cleanPayload(): void {
    $p = new Payload();
    $p->data = 'static';
    $e = new Envelope();
    $e->payload = $p;
    echo $e->payload->data;
}

function otherProperty(): void {
    $p = new Payload();
    $p->data = (string) $_GET['x'];
    $e = new Envelope();
    $e->payload = $p;
    echo $e->note;
}
