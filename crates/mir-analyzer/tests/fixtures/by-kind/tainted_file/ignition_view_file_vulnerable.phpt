===description===
Request parameters a controller passes to a solution through its interface pick the view file
the solution reads and rewrites (Ignition 2.5.1, CVE-2021-3129).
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
        $originalContents = (string) file_get_contents($parameters['viewFile']);
        return str_replace('$' . $parameters['variableName'], '$' . $parameters['variableName'] . " ?? ''", $originalContents);
    }
}

function execute(RunnableSolution $solution): void {
    $solution->run((array) $_POST['parameters']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
}
