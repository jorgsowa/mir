===description===
With `taintCliInput`, command-line input is a taint source: `$argv`, `$_SERVER['argv']`,
`getopt()`, `readline()`, reads of STDIN, Symfony Console arguments, options and answers,
and Laravel command arguments and options, also through a helper's summary.
===config===
<mir taintCliInput="true">
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <PossiblyInvalidArrayAccess errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Symfony\Component\Console\Input {
    interface InputInterface {
        public function getArgument(string $name): mixed;
        public function getOption(string $name): mixed;
    }
}

namespace Illuminate\Console {
    abstract class Command {
        public function argument(?string $key = null): mixed { return null; }
        public function option(?string $key = null): mixed { return null; }
    }
}

namespace {
    use Symfony\Component\Console\Input\InputInterface;

    system('ls ' . $argv[1]);
//  ^^^^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
    system('ls ' . $_SERVER['argv'][1]);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection

    function options(): void {
        $opts = getopt('d:');
        system('ls ' . $opts['d']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
        system('ls ' . trim((string) fgets(STDIN)));
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
        system('ls ' . readline('dir? '));
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
        system('ls -- ' . escapeshellarg((string) readline('dir? ')));
    }

    function directory(InputInterface $input): string {
        return (string) $input->getArgument('dir');
    }

    function symfony(InputInterface $input): void {
        system('ls ' . $input->getOption('dir'));
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
        system('ls ' . directory($input));
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
    }

    class ListCommand extends Illuminate\Console\Command {
        public function handle(): void {
            system('ls ' . $this->argument('dir'));
//          ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
        }
    }
}
