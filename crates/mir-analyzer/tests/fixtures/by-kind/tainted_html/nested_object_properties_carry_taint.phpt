===description===
An object stored in another object's property keeps its properties apart, read through a chain or a method on the holder's property.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <InvalidArgument errorLevel="suppress"/>
    <InvalidReturnStatement errorLevel="suppress"/>
    <InvalidReturnType errorLevel="suppress"/>
    <MixedReturnStatement errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
class Item {
    public function __construct(public string $value) {}
    public function get(): string { return $this->value; }
}
class Box {
    public function __construct(public Item $item) {}
}
class Service {
    private Item $item;
    private Item $fixed;
    public function __construct() {
        $this->item = new Item($_GET['a']);
        $this->fixed = new Item('static');
    }
    public function render(): void {
        echo $this->item->get();
//      ^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        echo $this->fixed->get();
        echo $this->item->value;
//      ^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }
}

$box = new Box(new Item($_GET['b']));
echo $box->item->value;
//<^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
$clean = new Box(new Item('static'));
echo $clean->item->value;

$holder = new Box(new Item('static'));
$holder->item = new Item($_GET['c']);
echo $holder->item->value;
//<^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
