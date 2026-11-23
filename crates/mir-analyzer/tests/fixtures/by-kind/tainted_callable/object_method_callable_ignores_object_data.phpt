===description===
A callable `[$object, 'method']` names a method of an object the code holds: tainted data in
the object's properties can't choose the code that runs. A tainted method name still can.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <InaccessibleMethod errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
class Kernel {
    protected $sitePath;
//  ^^^^^^^^^^^^^^^^^^^ MissingPropertyType: Property Kernel::$sitePath has no type annotation
    protected $data = [];
//  ^^^^^^^^^^^^^^^^^^^^ MissingPropertyType: Property Kernel::$data has no type annotation
    public function setSitePath($path) { $this->sitePath = $path; }
    public function boot() {
        $this->rebuild();
        $this->data['path'] = $this->sitePath;
        return $this->collect(['a', 'b'], [$this, 'moduleData']);
    }
    protected function rebuild() { $this->data = ['site' => $this->sitePath]; }
    protected function moduleData($name) { return $this->data[$name] ?? false; }
//                                                            ^^^^^ MixedArrayOffset: Mixed type used as array offset
    public function collect(array $names, callable $get) {
        $out = [];
        foreach ($names as $name) { $out[$name] = $get($name); }
        return $out;
    }
}
function handle(): void {
    $kernel = new Kernel();
    $kernel->setSitePath($_SERVER['HTTP_HOST']);
    $kernel->boot();
    $other = new Kernel();
    $other->setSitePath('sites/default');
    $method = $_GET['m'];
    $other->collect(['a'], [$other, $method]);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
}
