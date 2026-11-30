===description===
phpMyAdmin's `Core::securePath()` collapses every run of dots to one, so no `..` is left in a
name it appends to the upload directory. The raw name still reports.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace PhpMyAdmin {
    final class Core {
        public static function securePath(string $path): string {
            return (string) preg_replace('@\.\.*@', '.', $path);
        }
    }
}

namespace App {
    use PhpMyAdmin\Core;

    function import(string $uploadDir): void {
        readfile($uploadDir . '/' . Core::securePath((string) $_POST['local_import_file']));
    }

    function raw(string $uploadDir): void {
        readfile($uploadDir . '/' . (string) $_POST['local_import_file']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
    }
}
