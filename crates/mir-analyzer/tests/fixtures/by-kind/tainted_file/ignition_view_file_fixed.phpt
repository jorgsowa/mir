===description===
Ignition 2.5.2's check (an absolute or `./` path ending in `.blade.php`) rules out stream
wrappers but still lets the client choose which Blade file is read and rewritten, so the
path stays reported.
===config===
<mir>
  <issueHandlers>
    <ImpossibleIdenticalComparison errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedArgument errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
interface RunnableSolution {
    public function run(array $parameters = []);
}

class MakeViewVariableOptionalSolution implements RunnableSolution {
    public function run(array $parameters = []) {
        $output = $this->makeOptional($parameters);
        if ($output !== false) {
            file_put_contents($parameters['viewFile'], $output);
        }
    }

    public function makeOptional(array $parameters = []) {
        if (! $this->isSafePath($parameters['viewFile'])) {
            return false;
        }
        $originalContents = (string) file_get_contents($parameters['viewFile']);
        return str_replace('$' . $parameters['variableName'], '$' . $parameters['variableName'] . " ?? ''", $originalContents);
    }

    protected function isSafePath(string $path): bool {
        if (! str_starts_with($path, '/') && ! str_starts_with($path, './')) {
            return false;
        }
        if (! str_ends_with($path, '.blade.php')) {
            return false;
        }
        return true;
    }
}

function execute(RunnableSolution $solution): void {
    $solution->run((array) $_POST['parameters']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
}
