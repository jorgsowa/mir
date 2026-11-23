===description===
A method reading many properties of `$this` still keeps the keys of an array parameter apart
from its values, also when the array is built only on one branch (`$ids ? array_flip($ids) : false`).
===config===
<mir>
  <issueHandlers>
    <MissingPropertyType errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedFunctionCall errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedArrayOffset errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
class Storage {
    public $p0 = "";
    public $p1 = "";
    public $p2 = "";
    public $p3 = "";
    public $p4 = "";
    public $p5 = "";
    public $p6 = "";
    public $p7 = "";
    public $p8 = "";
    public $p9 = "";
    public $p10 = "";
    public $p11 = "";
    public $p12 = "";
    public $p13 = "";
    public $p14 = "";
    public $p15 = "";
    public $p16 = "";
    public $p17 = "";
    public $p18 = "";
    public $p19 = "";

    public function describe(): string { return $this->p0 . $this->p1 . $this->p2 . $this->p3 . $this->p4 . $this->p5 . $this->p6 . $this->p7 . $this->p8 . $this->p9 . $this->p10 . $this->p11 . $this->p12 . $this->p13 . $this->p14 . $this->p15 . $this->p16 . $this->p17 . $this->p18 . $this->p19; }
    public function loadMultiple(?array $ids, array $entities): array|false {
        $flipped = $ids ? array_flip($ids) : false;
        $this->describe();
        if ($flipped) {
            foreach ($flipped as $id => $unused) {
                $flipped[$id] = $entities[$id] ?? null;
            }
        }
        return $flipped;
    }
    public function load(string $id, array $entities): mixed {
        $found = $this->loadMultiple([$id], $entities);
        return $found[$id] ?? null;
    }
    public function run(array $entities): void { $f = $this->load($_GET['id'], $entities); $f(); }
//                                                                ^^^^^^^^^^^ MixedArgument: Argument $id of load() is mixed
    public function keys(): void {
        $flipped = $this->loadMultiple([$_GET['id']], []);
        foreach ($flipped as $k => $v) { echo $k; }
//                                 ^^ UnusedForeachValue: Foreach value $v is never read
//                                       ^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }
}
