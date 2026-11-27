===description===
A callee reading `$param->prop` sees only what the argument holds in that property: taint in
another property of the same object doesn't reach it, also when the object is passed on,
narrowed by `instanceof`, copied, read through `?->` or one level deeper (`$c->sub`). A property
the callee overwrites holds what it wrote. A whole tainted object taints each of its properties.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedPropertyFetch errorLevel="suppress"/>
    <MixedReturnStatement errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <UnusedReturnValue errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MissingPropertyType errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
class Item { public $cid = ''; public $data = ''; public $sub = null; }

function prep(object $c) { return unserialize($c->data); }

function otherPropTainted(): void {
    $item = new Item();
    $item->cid = $_GET['x'];
    prep($item);
}

function samePropTainted(): void {
    $item = new Item();
    $item->data = $_GET['x'];
    prep($item);
//  ^^^^^^^^^^^ TaintedUnserialize: Tainted unserialize() payload — possible object injection
}

function wholeObjectTainted(): void {
    prep(json_decode($_GET['x']));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedUnserialize: Tainted unserialize() payload — possible object injection
}

function forward(object $c) { return prep($c); }

function forwardedOtherProp(): void {
    $item = new Item();
    $item->cid = $_GET['x'];
    forward($item);
}

function forwardedSameProp(): void {
    $item = new Item();
    $item->data = $_GET['x'];
    forward($item);
//  ^^^^^^^^^^^^^^ TaintedUnserialize: Tainted unserialize() payload — possible object injection
}

function viaSub(object $c) { return prep($c->sub); }

function subOtherProp(): void {
    $item = new Item();
    $item->cid = $_GET['x'];
    viaSub($item);
}

function subTainted(): void {
    $item = new Item();
    $item->sub = json_decode($_GET['x']);
    viaSub($item);
//  ^^^^^^^^^^^^^ TaintedUnserialize: Tainted unserialize() payload — possible object injection
}

function guarded($c) {
    if ($c instanceof Item) {
        unserialize($c->data);
    }
}

function guardedSameProp(): void {
    $item = new Item();
    $item->data = $_GET['x'];
    guarded($item);
//  ^^^^^^^^^^^^^^ TaintedUnserialize: Tainted unserialize() payload — possible object injection
}

function guardedOtherProp(): void {
    $item = new Item();
    $item->cid = $_GET['x'];
    guarded($item);
}

function guardedScalar(): void {
    guarded($_GET['x']);
}

function overwrite(object $c) {
    $c->data = 'a:0:{}';
    unserialize($c->data);
}

function overwritten(): void {
    $item = new Item();
    $item->data = $_GET['x'];
    overwrite($item);
//  ^^^^^^^^^^^^^^^^ TaintedUnserialize: Tainted unserialize() payload — possible object injection
}

function copied(object $c) {
    $d = $c;
    unserialize($d->data);
}

function copiedSameProp(): void {
    $item = new Item();
    $item->data = $_GET['x'];
    copied($item);
//  ^^^^^^^^^^^^^ TaintedUnserialize: Tainted unserialize() payload — possible object injection
}

function copiedOtherProp(): void {
    $item = new Item();
    $item->cid = $_GET['x'];
    copied($item);
}

function nullsafe(?object $c) {
    unserialize($c?->data);
}

function nullsafeSameProp(): void {
    $item = new Item();
    $item->data = $_GET['x'];
    nullsafe($item);
//  ^^^^^^^^^^^^^^^ TaintedUnserialize: Tainted unserialize() payload — possible object injection
}

function nullsafeOtherProp(): void {
    $item = new Item();
    $item->cid = $_GET['x'];
    nullsafe($item);
}
