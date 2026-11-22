===description===
A URL Symfony's `UriSigner::check()` accepted was signed by the app, and one
Drupal's `UrlHelper::isExternal()` rejected is a local path: neither redirects off-site.
The passing branch of `isExternal()`, or an unchecked URL, is still reported.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Symfony\Component\HttpFoundation {
    class UriSigner {
        public function check(string $uri): bool { return true; }
    }
}

namespace Drupal\Component\Utility {
    class UrlHelper {
        public static function isExternal(string $path): bool { return true; }
    }
}

namespace App {
    use Drupal\Component\Utility\UrlHelper;
    use Symfony\Component\HttpFoundation\UriSigner;

    function signed(UriSigner $signer): void {
        $url = $_GET['next'];
        if ($signer->check($url)) {
            header('Location: ' . $url);
        }
    }

    function unsigned(UriSigner $signer): void {
        $url = $_GET['next'];
        if (!$signer->check($url)) {
            header('Location: ' . $url);
//          ^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHeader: Tainted HTTP header — possible header injection or open redirect
        }
    }

    function local(): void {
        $url = $_GET['destination'];
        if (UrlHelper::isExternal($url)) {
            header('Location: ' . $url);
//          ^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHeader: Tainted HTTP header — possible header injection or open redirect
            return;
        }
        header('Location: ' . $url);
    }
}
