===description===
A first-class callable of a method, on a variable or a new object, keeps the sinks its parameters reach.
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
class View {
    public function out(string $s): void { echo $s; }
    public function safe(string $s): void { echo htmlspecialchars($s); }
}
$f = (new View())->out(...);
$f($_GET['a']);
//<^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
$view = new View();
$g = $view->out(...);
$g($_GET['b']);
//<^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
$h = $view->safe(...);
$h($_GET['c']);
