===description===
A global gets no class from its writes when one stores something other than a
`new` object of that class anywhere in the program: another class, `null`, an
array element or a `foreach` target. A declared `@global` type wins.
===config===
<mir>
  <issueHandlers>
    <UndefinedVariable errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
    <UnusedForeachValue errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file:setup.php===
<?php
class A {}
class B {}
function a(): void { global $either; $either = new A(); }
function b(): void { global $either; $either = new B(); }
function open(): void { global $closable; $closable = new A(); }
function close(): void { global $closable; $closable = null; }
function list_init(): void { global $list; $list = new A(); }
$list[] = 1;
function loop_init(): void { global $item; $item = new A(); }
foreach ([1, 2] as $item) {}
function local(): void { $local = new A(); }
/** @global B $declared */
function declared(): void { global $declared; $declared = new A(); }
===file:page.php===
<?php
/** @mir-check $either is mixed */
echo 1;
/** @mir-check $closable is mixed */
echo 1;
/** @mir-check $list is mixed */
echo 1;
/** @mir-check $item is mixed */
echo 1;
/** @mir-check $local is mixed */
echo 1;
/** @mir-check $declared is B */
echo 1;
