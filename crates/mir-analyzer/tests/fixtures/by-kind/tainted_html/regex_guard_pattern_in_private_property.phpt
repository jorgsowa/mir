===description===
A `preg_match()` pattern held in a private property with one literal value guards like the
literal itself, unless the class can set the property to another value.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MissingPropertyType errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
class Slug {
    private $pattern = '/^[a-z0-9-]+$/D';
    public function show(string $s): void {
        if (preg_match($this->pattern, $s)) { echo $s; }
    }
}
class Loose {
    private $pattern = '/^[a-z0-9-]+$/D';
    public function set(string $p): void { $this->pattern = $p; }
    public function show(string $s): void {
        if (preg_match($this->pattern, $s)) { echo $s; }
    }
}
(new Slug())->show((string) $_GET['s']);
(new Loose())->show((string) $_GET['s']);
//<^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
