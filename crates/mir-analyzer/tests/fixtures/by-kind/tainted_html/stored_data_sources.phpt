===description===
With `taintStored`, data the application stored earlier is a source: `$_SESSION`, rows from
mysqli, PDO and Doctrine, a session read through Laravel, and Eloquent models, whether loaded
statically, through a builder chain or typed as a model. Declared properties, counts and
escaped values stay unreported.
===config===
<mir taintStored="true">
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedMethodCall errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <MixedPropertyFetch errorLevel="suppress"/>
    <UndefinedMagicPropertyFetch errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <PossiblyInvalidArgument errorLevel="suppress"/>
    <PossiblyNullPropertyFetch errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Doctrine\Persistence {
    interface ObjectRepository {
        public function find(mixed $id): ?object;
    }
}

namespace Illuminate\Database\Eloquent {
    abstract class Model {
        public function __get(string $key): mixed { return null; }
        /** @return mixed */
        public static function __callStatic(string $method, array $args) { return null; }
    }
    class Builder {
        public function where(string $column, mixed $value): static { return $this; }
        public function first(): mixed { return null; }
    }
}

namespace {
    function sessionId(): void {
        echo $_SESSION['name'];
//      ^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        echo htmlspecialchars($_SESSION['name']);
    }

    function guestbook(mysqli $db): void {
        $result = mysqli_query($db, 'SELECT name, comment FROM guestbook');
        while ($row = mysqli_fetch_assoc($result)) {
            echo $row['comment'];
//          ^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        }
    }

    function pdo(PDO $pdo): void {
        $stmt = $pdo->prepare('SELECT bio FROM users WHERE id = ?');
        $stmt->execute([1]);
        echo $stmt->fetchColumn();
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        echo $stmt->rowCount();
    }

    function doctrine(\Doctrine\Persistence\ObjectRepository $posts): void {
        $post = $posts->find(1);
        echo $post->title;
//      ^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    }
}

namespace App\Models {
    use Illuminate\Database\Eloquent\Model;

    /** @method static \Illuminate\Database\Eloquent\Builder where(string $column, mixed $value) */
    final class Post extends Model {
        public int $views = 0;
    }
}

namespace App\Http\Controllers {
    use App\Models\Post;

    final class PostController {
        public function show(Post $post): void {
            echo $post->body;
//          ^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
            echo $post->views;
        }

        public function latest(): void {
            echo Post::find(1)->title;
//          ^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
            echo Post::where('published', true)->first()->title;
//          ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
        }
    }
}
