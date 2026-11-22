===description===
Framework escaping helpers remove HTML taint: Drupal's `Xss::filter()`,
`Xss::filterAdmin()`, `Html::escape()` and `UrlHelper::filterBadProtocol()`,
Symfony's `HtmlSanitizerInterface::sanitize()`, mews/purifier's `Purifier::clean()`;
identifiers from `Html::getId()`, `Html::getClass()` or Laravel's `Str::slug()` are
safe for every sink. Drupal's `UrlHelper::stripDangerousProtocols()` doesn't escape.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Drupal\Component\Utility {
    class Xss {
        public static function filter(string $string, ?array $tags = null): string { return $string; }
        public static function filterAdmin(string $string): string { return $string; }
    }
    class Html {
        public static function escape(string $text): string { return $text; }
        public static function getId(string $id): string { return $id; }
        public static function getClass(string $class): string { return $class; }
    }
    class UrlHelper {
        public static function filterBadProtocol(string $string): string { return $string; }
        public static function stripDangerousProtocols(string $uri): string { return $uri; }
    }
}

namespace Symfony\Component\HtmlSanitizer {
    interface HtmlSanitizerInterface {
        public function sanitize(string $input): string;
    }
}

namespace Illuminate\Support {
    class Str {
        public static function slug(string $title, string $separator = '-'): string { return $title; }
    }
}

namespace Mews\Purifier\Facades {
    class Purifier {
        public static function clean(string $dirty): string { return $dirty; }
    }
}

namespace App {
    use Drupal\Component\Utility\{Html, UrlHelper, Xss};
    use Illuminate\Support\Str;
    use Mews\Purifier\Facades\Purifier;
    use Symfony\Component\HtmlSanitizer\HtmlSanitizerInterface;

    function render(HtmlSanitizerInterface $sanitizer): void {
        $in = $_GET['in'];
        echo Xss::filter($in);
        echo Xss::filterAdmin($in);
        echo Html::escape($in);
        echo UrlHelper::filterBadProtocol($in);
        echo $sanitizer->sanitize($in);
        echo Purifier::clean($in);
        echo UrlHelper::stripDangerousProtocols($in);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }

    function identifiers(\PDO $pdo): void {
        $in = $_GET['in'];
        $pdo->query("SELECT * FROM t WHERE slug = '" . Str::slug($in) . "'");
        $pdo->query("SELECT * FROM t WHERE id = '" . Html::getId($in) . "'");
        $pdo->query("SELECT * FROM t WHERE c = '" . Html::getClass($in) . "'");
        $pdo->query("SELECT * FROM t WHERE c = '" . Html::escape($in) . "'");
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
    }
}
