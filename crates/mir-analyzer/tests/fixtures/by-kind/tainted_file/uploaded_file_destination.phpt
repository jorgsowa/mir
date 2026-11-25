===description===
Where an uploaded file is saved: the directory and name of `move()` and Laravel's
`storeAs()`. A name built from the client's file name or extension can save a script
under a public directory; a generated name can't.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Symfony\Component\HttpFoundation {
    class Request {}
}

namespace Symfony\Component\HttpFoundation\File {
    class File {
        public function move(string $directory, ?string $name = null): self { return $this; }
    }
    class UploadedFile extends File {
        public function getClientOriginalName(): string { return ''; }
        public function getClientOriginalExtension(): string { return ''; }
    }
}

namespace Illuminate\Http {
    class UploadedFile extends \Symfony\Component\HttpFoundation\File\UploadedFile {
        public function storeAs(string $path, ?string $name = null): string|false { return ''; }
        public function hashName(): string { return ''; }
    }
    class Request extends \Symfony\Component\HttpFoundation\Request {
        public function file(string $key): UploadedFile { return new UploadedFile(); }
    }
}

namespace App {
    use Illuminate\Http\Request;

    function avatar(Request $request): void {
        $file = $request->file('avatar');
        $file->move('/var/www/public/uploads', time() . '.' . $file->getClientOriginalExtension());
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
        $file->storeAs('avatars', $file->getClientOriginalName());
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
        $file->move('/var/www/public/uploads', $file->hashName());
        $file->storeAs('avatars', 'avatar-' . bin2hex(random_bytes(8)) . '.png');
    }
}
