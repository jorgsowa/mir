===description===
A branch that HTML-escapes everything it echoes under a flag the caller doesn't pass is the
HTML output mode; the raw echo in the other branch writes another format, like a download.
A flag the caller passes, or an escaping branch that falls through, still reports.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
final class Output {
    public static bool $asFile = false;
    private bool $html = true;
    public string $compression = '';
    private string $buffer = '';

    public function addLine(string $line): void {
        if ($this->compression !== '') {
            $this->buffer .= $line;
            echo $this->buffer;
            return;
        }
        if (! self::$asFile) {
            echo htmlspecialchars($line, ENT_COMPAT);
            return;
        }
        echo $line;
    }

    public function write(string $line): void {
        if ($this->html) {
            echo htmlspecialchars($line);
        } else {
            echo $line;
        }
    }

    public function show(string $line, bool $raw): void {
        if (! $raw) {
            echo htmlspecialchars($line);
            return;
        }
        echo $line;
    }

    public function fallsThrough(string $line): void {
        if (! self::$asFile) {
            echo htmlspecialchars($line);
        }
        echo $line;
    }
}

function run(Output $o): void {
    $o->addLine($_GET['x']);
    $o->write($_GET['x']);
    $o->show($_GET['x'], true);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    $o->fallsThrough($_GET['x']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
