===description===
Templates print Twig's `Markup`, Laravel's `HtmlString` and Drupal's `Markup::create()`
without escaping, so wrapping request data in them is XSS. Escaped input isn't reported,
nor is a wrapper around a parameter: libraries wrap HTML they filtered themselves.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Twig {
    class Markup {
        public function __construct(string $content, string $charset) {}
    }
}

namespace Illuminate\Support {
    class HtmlString {
        public function __construct(string $html = '') {}
    }
}

namespace Drupal\Component\Render {
    interface MarkupInterface {}
}

namespace Drupal\Core\Render {
    final class Markup implements \Drupal\Component\Render\MarkupInterface {
        public static function create(string $string): static { return new static(); }
    }
}

namespace App {
    use Drupal\Core\Render\Markup;
    use Illuminate\Support\HtmlString;

    function wrap(): void {
        $in = $_GET['in'];
        $a = new \Twig\Markup($in, 'UTF-8');
//           ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        $b = new HtmlString($in);
//           ^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        $c = Markup::create($in);
//           ^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        $d = new HtmlString(htmlspecialchars($in));
        $e = Markup::create('<b>' . htmlspecialchars($in) . '</b>');
    }

    function wrapFiltered(string $filtered): HtmlString {
        return new HtmlString($filtered);
    }

    function callsLibrary(): void {
        wrapFiltered($_GET['in']);
    }
}
