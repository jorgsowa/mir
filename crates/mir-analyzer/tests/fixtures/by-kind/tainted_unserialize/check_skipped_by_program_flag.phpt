===description===
`$flag || <check>` holding, or `!$flag && !<check>` failing, still proves the check
when the flag is a setting of the program's own, also through a variable holding
the condition. A flag read from the request, or a check on a different value,
proves nothing.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedMethodCall errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
const ALLOW_UNSIGNED = false;

final class Loader {
    /** @var object */
    private $config;

    public function negatedConjunction(string $key): mixed {
        $data = $_COOKIE['d'];
        if (!$this->config->get('allow_unsigned') && !hash_equals(hash_hmac('sha256', $data, $key), $_COOKIE['sig'])) {
            throw new RuntimeException();
        }
        return unserialize($data);
    }

    public function storedDisjunction(string $key): mixed {
        $data = $_COOKIE['d'];
        $ok = ALLOW_UNSIGNED || hash_equals(hash_hmac('sha256', $data, $key), $_COOKIE['sig']);
        if (!$ok) {
            throw new RuntimeException();
        }
        return unserialize($data);
    }

    public function requestFlag(string $key): mixed {
        $data = $_COOKIE['d'];
        $ok = $_GET['skip'] || hash_equals(hash_hmac('sha256', $data, $key), $_COOKIE['sig']);
        if (!$ok) {
            throw new RuntimeException();
        }
        return unserialize($data);
//             ^^^^^^^^^^^^^^^^^^ TaintedUnserialize: Tainted unserialize() payload — possible object injection
    }
}

$a = $_GET['a'];
$b = $_GET['b'];
if (ctype_digit($a) || ctype_digit($b)) {
    echo $b;
//  ^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
}
