===description===
Not reported when the arguments carry no taint, when the receiver's class
resolves the method (its sinks are checked instead), or when a cast removed the
taint.
===config===
<mir>
  <issueHandlers>
    <UntracedTaint errorLevel="warning"/>
    <UndefinedFunction errorLevel="suppress"/>
    <UndefinedClass errorLevel="suppress"/>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingPropertyType errorLevel="suppress"/>
    <MixedMethodCall errorLevel="suppress"/>
    <MixedFunctionCall errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace App;

function literal_only($db): void {
    $db->query('SELECT 1');
}

function typed(\PDO $db): void {
    $db->query('SELECT * FROM posts WHERE id = ' . $_GET['id']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
}

function sanitized_scalar($db): void {
    $db->find((int) $_GET['id']);
}

final class Builder {
    /** @param array<string, mixed> $args */
    public function __call(string $name, array $args): static { return $this; }
    public function where(string $column, mixed $value): static { return $this; }
}

function declared_method(Builder $builder): void {
    $builder->where('id', $_GET['id']);
}
