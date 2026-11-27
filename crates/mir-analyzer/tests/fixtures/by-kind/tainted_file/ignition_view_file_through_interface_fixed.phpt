===description===
Ignition 2.5.2 only reads and writes a `viewFile` that starts with `/` or `./` and ends
with `.blade.php`, so a stream wrapper such as `phar://` can't be given (CVE-2021-3129).
Known miss: the report stays, since the check is in `makeOptional()` and `run()` writes the
file only when its `false` result says the check passed. The vulnerable release is `ignition_view_file_through_interface_vulnerable.phpt`.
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
        if (! $this->isSafePath($parameters['viewFile'])) {
            return false;
        }
        $originalContents = file_get_contents($parameters['viewFile']);
        $newContents = str_replace('$' . $parameters['variableName'], '$' . $parameters['variableName'] . " ?? ''", (string) $originalContents);
        if ($newContents === $originalContents) {
            return false;
        }
        return $newContents;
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
