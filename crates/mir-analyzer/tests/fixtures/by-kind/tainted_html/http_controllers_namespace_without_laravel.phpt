===description===
A `*Controller` class under `Http\Controllers` is only taken for a Laravel controller in
a Laravel project: elsewhere its string parameters are ordinary arguments.
===config===
<mir>
  <issueHandlers>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace App\Http\Controllers;

final class PostController {
    public function show(string $id): void {
        echo $id;
    }
}
