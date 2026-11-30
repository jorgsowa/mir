===description===
Drupal's local stream wrappers resolve a normalized `scheme://` URI or an image style derivative URI only inside the wrapper's directory.
===config===
<mir>
  <issueHandlers>
    <MixedArrayAccess errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <MixedArgument errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Drupal\Core\StreamWrapper {
    interface StreamWrapperManagerInterface {
        public function normalizeUri(string $uri): string;
    }
}
namespace Drupal\image {
    interface ImageStyleInterface {
        public function buildUri(string $uri): string;
    }
}
namespace App {
    use Drupal\Core\StreamWrapper\StreamWrapperManagerInterface;
    use Drupal\image\ImageStyleInterface;

    function serve(StreamWrapperManagerInterface $wrappers, ImageStyleInterface $style): void {
        $uri = $wrappers->normalizeUri('private://' . $_GET['file']);
        readfile($uri);
        readfile($style->buildUri('public://' . $_GET['file']));
        readfile('private://' . $_GET['file']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
    }
}
