===description===
`preg_match('/[^a-z_]/', $x) !== 1` or `=== 0` proves no character outside the class occurs in
`$x`, like `!preg_match(...)`. A class that lets SQL syntax through still leaves the value tainted.
===config===
<mir>
  <issueHandlers>
    <MixedAssignment errorLevel="suppress"/>
    <MixedArgument errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function run(string $sql): void { mysqli_query(mysqli_connect(), $sql); }
//                                             ^^^^^^^^^^^^^^^^ PossiblyInvalidArgument: Argument $mysql of mysqli_query() expects 'mysqli', possibly different type 'mysqli|false' provided
function notOne(): void { $n = $_POST['n']; if (preg_match('/[^a-zA-Z0-9_]+/', $n) !== 1) { run('SET GLOBAL ' . $n); } }
//                             ^^^^^^^^^^^ MixedArrayAccess: Array access on mixed type
function identicalZero(): void { $n = $_POST['n']; if (preg_match('/[^a-zA-Z0-9_]/', $n) === 0) { run('SET GLOBAL ' . $n); } }
//                                    ^^^^^^^^^^^ MixedArrayAccess: Array access on mixed type
function earlyExit(): void { $n = $_POST['n']; if (preg_match('/[^a-zA-Z0-9_]/', $n) === 1) { return; } run('SET GLOBAL ' . $n); }
//                                ^^^^^^^^^^^ MixedArrayAccess: Array access on mixed type
function matchedOnly(): void { $n = $_POST['n']; if (preg_match('/[^a-zA-Z0-9_]/', $n) === 1) { run('SET GLOBAL ' . $n); } }
//                                  ^^^^^^^^^^^ MixedArrayAccess: Array access on mixed type
//                                                                                              ^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
function allowsSyntax(): void { $n = $_POST['n']; if (preg_match('/[^a-zA-Z0-9_ ;]/', $n) !== 1) { run('SET GLOBAL ' . $n); } }
//                                   ^^^^^^^^^^^ MixedArrayAccess: Array access on mixed type
//                                                                                                 ^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
