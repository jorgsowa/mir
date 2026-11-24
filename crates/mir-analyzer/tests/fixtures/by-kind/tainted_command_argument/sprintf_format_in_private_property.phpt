===description===
A private property that holds only literal strings (its default, literals the class assigns,
or the default of a constructor parameter assigned or promoted to it) gives a `sprintf()`
command its format, each value checked (Symfony's `FileBinaryMimeTypeGuesser`,
CVE-2019-18888). A property the class sets from other data has no known format.
===config===
<mir>
  <issueHandlers>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedArgument errorLevel="suppress"/>
    <MissingPropertyType errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
class Guesser {
    private $cmd;
    public function __construct(string $cmd = 'file -b --mime %s 2>/dev/null') { $this->cmd = $cmd; }
    public function guess(string $path): void { passthru(sprintf($this->cmd, escapeshellarg($path))); }
}
class Promoted {
    public function __construct(private string $cmd = 'file -b %s') {}
    public function guess(string $path): void { passthru(sprintf($this->cmd, escapeshellarg($path))); }
}
class Separated {
    private $cmd = 'file -b -- %s';
    public function guess(string $path): void { passthru(sprintf($this->cmd, escapeshellarg($path))); }
}
class Written {
    private $cmd = 'file -b -- %s';
    public function set(string $c): void { $this->cmd = $c; }
    public function guess(string $path): void { passthru(sprintf($this->cmd, escapeshellarg($path))); }
}
class Two {
    private $cmd = 'file -b %s';
    public function alt(): void { $this->cmd = 'file -i %s'; }
    public function guess(string $path): void { passthru(sprintf($this->cmd, escapeshellarg($path))); }
}
(new Guesser())->guess((string) $_GET['p']);
//<^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCommandArgument: Tainted command argument can start with '-' — possible argument injection
(new Promoted())->guess((string) $_GET['p']);
//<^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCommandArgument: Tainted command argument can start with '-' — possible argument injection
(new Separated())->guess((string) $_GET['p']);
(new Written())->guess((string) $_GET['p']);
(new Two())->guess((string) $_GET['p']);
//<^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedCommandArgument: Tainted command argument can start with '-' — possible argument injection
