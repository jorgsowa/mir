===description===
An object whose property holds request data, built in place, returned by a factory or copied
to another variable, is reported where a method that outputs the property is called. A method
that doesn't output the property, and a property escaped before the object is built, aren't.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
final class Page {
    public function __construct(private string $body) {}
    public function render(): void { echo $this->body; }
    public function title(): void { echo 'title'; }
}

function make(string $body): Page {
    return new Page($body);
}

function built(): void {
    $p = new Page((string) $_GET['q']);
    $q = $p;
    $q->render();
//  ^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

function returned(): void {
    $p = make((string) $_GET['q']);
    $p->render();
//  ^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    $p->title();
}

function escaped(): void {
    $p = make(htmlspecialchars((string) $_GET['q']));
    $p->render();
}
