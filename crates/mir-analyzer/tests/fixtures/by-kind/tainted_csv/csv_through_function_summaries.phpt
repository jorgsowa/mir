===description===
A helper that writes its parameter as a CSV field is reported where a caller passes request
data, as is a helper's returned request data written as a field. A helper that prefixes the
field with literal text clears it for its callers.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
/** @param resource $out */
function writeName($out, string $name): void {
    fputcsv($out, [$name, 'x']);
}

/** @param resource $out */
function writeNote($out, string $note): void {
    fputcsv($out, ['Note: ' . $note]);
}

function requestedName(): string {
    return (string) $_POST['name'];
}

/** @param resource $out */
function passed($out): void {
    writeName($out, (string) $_POST['name']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCsv: Tainted CSV field — possible spreadsheet formula injection
    writeNote($out, (string) $_POST['note']);
}

/** @param resource $out */
function returned($out): void {
    fputcsv($out, [requestedName()]);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCsv: Tainted CSV field — possible spreadsheet formula injection
}
