===description===
A helper guards its argument when every way to a truthy result, or to returning at
all, passes a check on the unchanged parameter: early `return false` or `throw`
under a failed check, then a final `return`. Instance helpers called on `$this`
count like static ones. A helper that rewrites the parameter, returns early
before its check or returns true on the failure path doesn't guard it.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function isId(string $v): bool {
    if ($v === '') {
        return false;
    }
    if (!ctype_digit($v)) {
        return false;
    }
    return true;
}

function isShortId(string $v): bool {
    if (strlen($v) > 10) {
        return false;
    }
    return preg_match('/^[0-9]+$/', $v) === 1;
}

function trimmedId(string $v): bool {
    $v = trim($v);
    if (!ctype_digit($v)) {
        return false;
    }
    return true;
}

function permissive(string $v): bool {
    if (!ctype_digit($v)) {
        return true;
    }
    return true;
}

function assertId(string $v): void {
    $len = strlen($v);
    if ($len === 0) {
        throw new InvalidArgumentException();
    }
    if (!ctype_digit($v)) {
        throw new InvalidArgumentException();
    }
}

function assertAfterEarlyReturn(string $v): void {
    if ($v === 'skip') {
        return;
    }
    if (!ctype_digit($v)) {
        throw new InvalidArgumentException();
    }
}

class Controller {
    private function isValid(string $v): bool {
        return ctype_digit($v);
    }

    private function check(string $v): void {
        if (!ctype_digit($v)) {
            throw new InvalidArgumentException();
        }
    }

    public function viaTruthyHelper(): void {
        $id = $_GET['id'];
        if ($this->isValid($id)) {
            echo $id;
        }
    }

    public function viaAssertingHelper(): void {
        $id = $_GET['id'];
        $this->check($id);
        echo $id;
    }

    public function failedHelperBranch(): void {
        $id = $_GET['id'];
        if (!$this->isValid($id)) {
            echo $id;
//          ^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        }
    }
}

$a = $_GET['a'];
if (isId($a)) {
    echo $a;
}

$b = $_GET['b'];
if (isShortId($b)) {
    echo $b;
}

$c = $_GET['c'];
assertId($c);
echo $c;

$d = $_GET['d'];
if (trimmedId($d)) {
    echo $d;
//  ^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

$e = $_GET['e'];
if (permissive($e)) {
    echo $e;
//  ^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}

$f = $_GET['f'];
assertAfterEarlyReturn($f);
echo $f;
//<^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
