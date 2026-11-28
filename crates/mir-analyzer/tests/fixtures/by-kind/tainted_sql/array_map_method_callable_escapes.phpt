===description===
`array_map()` with a method as the callback (`$this->quote(...)`, `Util::quote(...)` or `[$this, 'quote']`) returns what the method returns, so a method that escapes each value clears it, while one that passes it through keeps it.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
final class Util
{
    public static function quote(string $value): string
    {
        return "'" . addslashes($value) . "'";
    }
}

final class Tables
{
    public function __construct(private \PDO $db) {}

    private function quote(string $value): string
    {
        return "'" . addslashes($value) . "'";
    }

    private function same(string $value): string
    {
        return $value;
    }

    public function byMethod(array $tables): void
    {
        $this->db->query('SELECT 1 FROM t WHERE n IN (' . implode(',', array_map($this->quote(...), $tables)) . ')');
    }

    public function byStaticMethod(array $tables): void
    {
        $this->db->query('SELECT 1 FROM t WHERE n IN (' . implode(',', array_map(Util::quote(...), $tables)) . ')');
    }

    public function byArrayCallable(array $tables): void
    {
        $this->db->query('SELECT 1 FROM t WHERE n IN (' . implode(',', array_map([$this, 'quote'], $tables)) . ')');
    }

    public function byPassthrough(array $tables): void
    {
        $this->db->query('SELECT 1 FROM t WHERE n IN (' . implode(',', array_map($this->same(...), $tables)) . ')');
    }
}

function page(Tables $t): void
{
    $t->byMethod($_GET['tables']);
//               ^^^^^^^^^^^^^^^ MixedArrayAccess: Array access on mixed type
    $t->byStaticMethod($_GET['tables']);
//                     ^^^^^^^^^^^^^^^ MixedArrayAccess: Array access on mixed type
    $t->byArrayCallable($_GET['tables']);
//                      ^^^^^^^^^^^^^^^ MixedArrayAccess: Array access on mixed type
    $t->byPassthrough($_GET['tables']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
//                    ^^^^^^^^^^^^^^^ MixedArrayAccess: Array access on mixed type
}
