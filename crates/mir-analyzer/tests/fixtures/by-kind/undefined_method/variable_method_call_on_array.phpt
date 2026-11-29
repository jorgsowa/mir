===description===
Variable method call on array
===file===
<?php
$arr = [];
$b = "foo";
$arr->$b();
//<^^^^^^^^^^ InvalidMethodCall: Cannot call method foo() on non-object type 'array{}'
