===description===
A parameter passed to a sink that depends on the call's other arguments, receiver
class or constructor is reported at callers that pass user input: XML parsed with
unsafe flags or on a document set to resolve entities, a Twig template, a path
opened by `new SplFileObject()` and a Symfony shell command line.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Twig {
    class Environment {
        public function createTemplate(string $template): object { return new \stdClass(); }
    }
}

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
    use Twig\Environment;

    function parseWithFlags(string $xml): void {
        simplexml_load_string($xml, 'SimpleXMLElement', LIBXML_NOENT);
    }

    function parseValidated(string $xml): void {
        $doc = new \DOMDocument();
        $doc->validateOnParse = true;
        $doc->loadXML($xml);
    }

    function compile(Environment $twig, string $source): void {
        $twig->createTemplate($source);
    }

    function open(string $path): void {
        new \SplFileObject($path);
    }

    function run(string $command): void {
        Process::fromShellCommandline($command);
    }

    function handle(Environment $twig): void {
        parseWithFlags((string) $_POST['xml']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedXml: Tainted XML parsed with entity expansion, DTD loading or huge documents enabled — possible XXE or XML denial of service
        parseValidated((string) $_POST['xml']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedXml: Tainted XML parsed with entity expansion, DTD loading or huge documents enabled — possible XXE or XML denial of service
        compile($twig, (string) $_POST['template']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedEval: Tainted code — possible code injection
        open((string) $_GET['file']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
        run((string) $_GET['cmd']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedShell: Tainted shell command — possible command injection
    }
}
