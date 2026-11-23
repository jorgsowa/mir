===description===
A function returning a list of values keeps each element's taint apart, so destructuring the call
(`[$names, $raw] = f()`) or reading one element gives that element's taint only.
===config===
<mir>
  <issueHandlers>
    <MixedAssignment errorLevel="suppress"/>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function run(string $sql): void { mysqli_query(mysqli_connect(), $sql); }
//                                             ^^^^^^^^^^^^^^^^ PossiblyInvalidArgument: Argument $mysql of mysqli_query() expects 'mysqli', possibly different type 'mysqli|false' provided
/** @return array{list<string>, array} */
function split(array $raw): array {
    $names = [];
    foreach ($raw as $name) {
        if (preg_match('/[^a-z_]/', $name) !== 1) {
            $names[] = $name;
        }
    }
    return [$names, $raw];
}
class Queries {
    /** @return array{string, string} */
    private function build(string $user): array { return ['SELECT 1', 'SELECT ' . $user]; }
    public function safe(): void { [$fixed, $built] = $this->build($_POST['u']); run($fixed); }
//                                          ^^^^^^ UnusedVariable: Variable $built is never read
    public function unsafe(): void { [$fixed, $built] = $this->build($_POST['u']); run($built); }
//                                    ^^^^^^ UnusedVariable: Variable $fixed is never read
//                                                                                 ^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    public function element(): void { $q = $this->build($_POST['u']); run($q[0]); }
}
function namesOnly(): void { [$names, $raw] = split($_POST['d']); run(implode(',', $names)); }
//                                    ^^^^ UnusedVariable: Variable $raw is never read
function rawToo(): void { [$names, $raw] = split($_POST['d']); run(implode(',', $raw)); }
//                         ^^^^^^ UnusedVariable: Variable $names is never read
//                                                             ^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
function keyed(): void { ['k' => $k, 'v' => $v] = ['k' => 'safe', 'v' => $_POST['v']]; run($k); run($v); }
//                                                                                              ^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
