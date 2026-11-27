===description===
Ignition 2.5.1's `MakeViewVariableOptionalSolution` reads and writes the request's
`viewFile` parameter, reached through the `RunnableSolution` interface
(CVE-2021-3129). The fixed release is `ignition_view_file_through_interface_fixed.phpt`.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <MixedMethodCall errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingPropertyType errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
interface Solution {}

interface RunnableSolution extends Solution {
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
        $originalContents = file_get_contents($parameters['viewFile']);
        $newContents = str_replace('$' . $parameters['variableName'], '$' . $parameters['variableName'] . " ?? ''", (string) $originalContents);
        if ($newContents === $originalContents) {
            return false;
        }
        return $newContents;
    }
}

class SolutionProviderRepository {
    public function getSolutionForClass(string $class): ?Solution {
        return $class === MakeViewVariableOptionalSolution::class ? new MakeViewVariableOptionalSolution() : null;
    }
}

class ExecuteSolutionController {
    public function __invoke(SolutionProviderRepository $solutions): void {
        $solution = $solutions->getSolutionForClass((string) $_POST['solution']);
        if ($solution instanceof RunnableSolution) {
            $solution->run((array) $_POST['parameters']);
//          ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
        }
    }
}
