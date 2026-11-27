===description===
Request data as the separator, enclosure or escape of `fputcsv()`, or in a row written with
`fwrite()`, isn't a CSV field, nor is an argument of a `fputcsv()` method of a class that
isn't `SplFileObject`.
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
final class Exporter {
    public function fputcsv(array $fields): void {}
}

/** @param resource $out */
function lookAlikes($out, Exporter $exporter): void {
    fputcsv($out, ['a', 'b'], (string) $_GET['sep'], (string) $_GET['enc'], (string) $_GET['esc']);
    fwrite($out, implode(',', ['id', (string) $_POST['name']]) . "\n");
    $exporter->fputcsv([$_POST['name']]);
}
