===description===
An omitted argument whose default is a global constant takes the constant's value in a
conditional return type.
===config===
<mir>
  <issueHandlers>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
define('OBJECT', 'OBJECT');

class Db {
    /**
     * @param 'OBJECT'|'ARRAY_A' $output
     * @return ($output is 'OBJECT' ? stdClass|null : array<array-key, mixed>|null)
     */
    public function getRow(string $query, string $output = OBJECT): stdClass|array|null {
        return null;
    }
}

/** @return stdClass|false */
function row(Db $db) {
    $r = $db->getRow('q');
    if (empty($r)) {
        return false;
    }
    return $r;
}

/** @return stdClass|false */
function rowAsArray(Db $db) {
    $r = $db->getRow('q', 'ARRAY_A');
    if (empty($r)) {
        return false;
    }
    return $r;
//  ^^^^^^^^^^ InvalidReturnType: Return type 'non-empty-array' is not compatible with declared 'stdClass|false'
}
