===description===
At file scope a function's `global $x` is the same variable, so calling a function that
documents `@global` defines it there. Inside a function the variable stays undefined.
===config===
<mir>
  <issueHandlers>
    <MixedMethodCall errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
class Connection {
    public function connect(): void {}
}

/** @global Connection $conn */
function init_connection(): void {
    global $conn;
    $conn = new Connection();
}

unset($conn);
init_connection();
$conn->connect();

function local(): void {
    init_connection();
    $conn->connect();
//  ^^^^^ UndefinedVariable: Variable $conn is not defined
}
