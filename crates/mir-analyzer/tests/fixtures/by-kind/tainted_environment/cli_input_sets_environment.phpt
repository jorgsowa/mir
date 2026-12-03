===description===
With `taintCliInput`, whoever runs a command already sets its process environment, so
command-line input written to `putenv()`, `$_SERVER` or `$_ENV` isn't reported (Symfony's
`bin/console --env`). The same input still reaches other sinks.
===config===
<mir taintCliInput="true">
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <PossiblyInvalidArrayAccess errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Symfony\Component\Console\Input {
    interface InputInterface {
        public function getOption(string $name): mixed;
        public function getParameterOption(string|array $values, mixed $default = false, bool $onlyParams = false): mixed;
    }
}

namespace {
    use Symfony\Component\Console\Input\InputInterface;

    putenv('APP_ENV=' . $argv[1]);
    $_SERVER['APP_ENV'] = $_SERVER['argv'][1];

    function option(InputInterface $input): void {
        $env = (string) $input->getOption('env');
        putenv('APP_ENV=' . $_SERVER['APP_ENV'] = $_ENV['APP_ENV'] = $env);
        echo $env;
//      ^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }

    function parameterOption(InputInterface $input): void {
        if (null !== $env = $input->getParameterOption(['--env', '-e'], null, true)) {
            putenv('APP_ENV=' . $_SERVER['APP_ENV'] = $env);
        }
    }

    function prompted(): void {
        putenv('APP_ENV=' . readline('Environment: '));
        $_ENV['APP_ENV'] = (string) (getopt('e:')['e'] ?? 'prod');
    }

    function request(): void {
        putenv('APP_ENV=' . $_GET['env']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedEnvironment: Tainted environment or PHP setting — the client can switch the app's environment, inject LD_PRELOAD or change PHP's configuration
    }
}
