===description===
A file a response sends is read from its path: Symfony's `new BinaryFileResponse($file)` and
`AbstractController::file()`, Laravel's `response()->download()`, `response()->file()` and
the `Response` facade's. A request value in the path can read any file the server can.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Symfony\Component\HttpFoundation {
    class Response {}
    class BinaryFileResponse extends Response {
        public function __construct(\SplFileInfo|string $file, int $status = 200) {}
    }
}

namespace Symfony\Bundle\FrameworkBundle\Controller {
    use Symfony\Component\HttpFoundation\BinaryFileResponse;

    abstract class AbstractController {
        protected function file(\SplFileInfo|string $file, ?string $fileName = null): BinaryFileResponse {
            return new BinaryFileResponse($file);
        }
    }
}

namespace Illuminate\Contracts\Routing {
    interface ResponseFactory {
        public function download(\SplFileInfo|string $file, ?string $name = null): object;
        public function file(\SplFileInfo|string $file, array $headers = []): object;
    }
}

namespace Illuminate\Support\Facades {
    class Response {
        public static function download(string $file): object { return new \stdClass(); }
    }
}

namespace App {
    use Illuminate\Contracts\Routing\ResponseFactory;
    use Illuminate\Support\Facades\Response;
    use Symfony\Bundle\FrameworkBundle\Controller\AbstractController;
    use Symfony\Component\HttpFoundation\BinaryFileResponse;

    final class FileController extends AbstractController {
        public function symfony(): BinaryFileResponse {
            new BinaryFileResponse('/data/' . $_GET['f']);
//          ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
            return $this->file('/data/' . $_GET['f']);
//                 ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
        }

        public function report(): BinaryFileResponse {
            return $this->file('/data/report.pdf');
        }
    }

    function laravel(ResponseFactory $factory): void {
        $factory->download('/data/' . $_GET['f']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
        $factory->file('/data/' . $_GET['f']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
        Response::download('/data/' . $_GET['f']);
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
        $factory->download('/data/report.pdf', $_GET['name']);
    }
}
