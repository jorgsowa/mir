===description===
Placeholders built from the keys of an array argument's elements carry those keys'
taint through by-reference outputs and nested summaries (Drupal 7's
`expandArguments()`, SA-CORE-2014-005). Renumbering the elements with `array_values()`
keeps only integer keys, and `array_filter()` keeps the keys of its argument.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function expand(string &$query, array $args): void {
    foreach (array_filter($args, 'is_array') as $key => $data) {
        $placeholders = [];
        foreach ($data as $i => $value) {
            $placeholders[$key . '_' . $i] = $value;
        }
        $query = (string) preg_replace('#' . $key . '\b#', implode(', ', array_keys($placeholders)), $query);
    }
}

function expandRenumbered(string &$query, array $args): void {
    foreach (array_filter($args, 'is_array') as $key => $data) {
        $placeholders = [];
        foreach (array_values($data) as $i => $value) {
            $placeholders[$key . '_' . $i] = $value;
        }
        $query = (string) preg_replace('#' . $key . '\b#', implode(', ', array_keys($placeholders)), $query);
    }
}

function run(PDO $pdo, string $query, array $args): void {
    expand($query, $args);
    $pdo->prepare($query);
}

function runRenumbered(PDO $pdo, string $query, array $args): void {
    expandRenumbered($query, $args);
    $pdo->prepare($query);
}

function vulnerable(PDO $pdo): void {
    run($pdo, 'SELECT uid FROM users WHERE name IN (:names)', [':names' => $_POST['names']]);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
}

function fixed(PDO $pdo): void {
    runRenumbered($pdo, 'SELECT uid FROM users WHERE name IN (:names)', [':names' => $_POST['names']]);
}

function filteredKeys(PDO $pdo): void {
    foreach (array_filter((array) $_POST['names']) as $name => $_) {
        $pdo->prepare("SELECT 1 FROM t WHERE c = $name");
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    }
}
