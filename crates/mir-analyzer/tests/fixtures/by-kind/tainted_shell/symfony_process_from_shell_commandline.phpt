===description===
`Process::fromShellCommandline()` runs its command through a shell.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Symfony\Component\Process {
    class Process {
        /** @param list<string> $command */
        public function __construct(array $command) {}
        public static function fromShellCommandline(string $command): static {
            return new static([]);
        }
    }
}

namespace App {
    use Symfony\Component\Process\Process;

    function listDir(): void {
        Process::fromShellCommandline('ls ' . $_GET['dir']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
    }

    function listQuoted(): void {
        Process::fromShellCommandline('ls ' . escapeshellarg((string) $_GET['dir']));
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCommandArgument: Tainted command argument can start with '-' — possible argument injection
    }
}
