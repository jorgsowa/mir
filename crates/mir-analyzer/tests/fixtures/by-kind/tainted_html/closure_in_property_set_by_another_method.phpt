===description===
A closure one method stores in `$this->prop` keeps its sinks when another method calls it.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingClosureParamType errorLevel="suppress"/>
    <MissingClosureReturnType errorLevel="suppress"/>
    <UnusedClosureParam errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
class Handler {
    private \Closure $render;
    private \Closure $safe;
    public function __construct() {
        $this->render = function (string $v): void { echo $v; };
        $this->safe = fn ($v) => print(htmlspecialchars($v));
    }
    public function handle(string $s): void { ($this->render)($s); }
    public function handleSafe(string $s): void { ($this->safe)($s); }
}
(new Handler())->handle($_GET['a']);
//<^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
(new Handler())->handleSafe($_GET['b']);
(new Handler())->handle('literal');
