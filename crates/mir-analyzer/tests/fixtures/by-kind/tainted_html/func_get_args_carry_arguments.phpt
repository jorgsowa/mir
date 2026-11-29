===description===
`func_get_args()` and `func_get_arg()` return the arguments the call passed; spreading `func_get_args()` passes each on in its own position.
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
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function all_args() {
    $args = func_get_args();
    echo $args[0];
}
all_args($_GET['a']);
//<^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
all_args('literal');

function one_arg() {
    echo func_get_arg(0);
}
one_arg($_GET['b']);
//<^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
one_arg('literal');

class Inner {
    public function where($column, $value = null) {
        if ($column instanceof \Closure) {
            $column($this);
        }
        echo $value;
    }
}
class Outer {
    public function __construct(private Inner $inner) {}
    public function where($column, $value = null) {
        $this->inner->where(...func_get_args());
    }
}
(new Outer(new Inner()))->where('id', $_GET['c']);
//<^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
(new Outer(new Inner()))->where($_GET['d']);
