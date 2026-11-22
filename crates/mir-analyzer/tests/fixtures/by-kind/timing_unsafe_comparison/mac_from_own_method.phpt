===description===
A method or function of the program's own that returns a `hash_hmac()` digest,
such as a URL signer's `computeHash()`, gives a digest too: comparing it with `===`
leaks how many leading characters match.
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
final class UriSigner {
    public function __construct(private string $secret) {}

    public function check(string $uri): bool {
        $hash = $_GET['_hash'] ?? '';
        return $this->computeHash($uri) === $hash;
//             ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TimingUnsafeComparison: a hash_hmac() digest is compared with ===, which returns sooner the fewer leading characters match; use hash_equals()
    }

    public function checkStored(string $uri): bool {
        $expected = self::sign($uri, $this->secret);
        return $expected == $_GET['_hash'];
//             ^^^^^^^^^^^^^^^^^^^^^^^^^^^ TimingUnsafeComparison: a hash_hmac() digest is compared with ==, which returns sooner the fewer leading characters match; use hash_equals()
    }

    public function checkConstantTime(string $uri): bool {
        return hash_equals($this->computeHash($uri), (string) ($_GET['_hash'] ?? ''));
    }

    public function checkLength(string $uri): bool {
        return $this->length($uri) === 64;
    }

    private function computeHash(string $uri): string {
        return base64_encode(hash_hmac('sha256', $uri, $this->secret, true));
    }

    private static function sign(string $uri, string $secret): string {
        return hash_hmac('sha256', $uri, $secret);
    }

    private function length(string $uri): int {
        return strlen($uri);
    }
}

function sign_token(string $data): string {
    return hash_hmac('sha256', $data, 'k');
}

function verify_token(string $data): bool {
    return sign_token($data) === $_COOKIE['sig'];
//         ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TimingUnsafeComparison: a hash_hmac() digest is compared with ===, which returns sooner the fewer leading characters match; use hash_equals()
}
