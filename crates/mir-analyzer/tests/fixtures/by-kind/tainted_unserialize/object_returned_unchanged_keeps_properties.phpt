===description===
A callee returning its object argument unchanged gives back the same object: each property
keeps its own taint instead of all of them tainting the whole result. Holds for a typed or
untyped parameter, a loop over fetched rows and a callee summarized on a parameter's taint.
===config===
<mir>
  <issueHandlers>
    <MissingParamType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <PossiblyInvalidArgument errorLevel="suppress"/>
    <MixedArgument errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedPropertyAssignment errorLevel="suppress"/>
    <MixedPropertyFetch errorLevel="suppress"/>
    <MixedArrayOffset errorLevel="suppress"/>
    <PossiblyFalseArgument errorLevel="suppress"/>
    <PossiblyFalsePropertyAssignment errorLevel="suppress"/>
    <UnusedReturnValue errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
/** @return object|false */
function prepare(object $row) {
    unserialize($row->data);
    return $row;
}

function otherPropTainted(object $row): void {
    $row->cid = (string) $_GET['cid'];
    $row = prepare($row);
    prepare($row);
}

function samePropTainted(object $row): void {
    $row->data = (string) $_GET['d'];
    $row = prepare($row);
//         ^^^^^^^^^^^^^ TaintedUnserialize: Tainted unserialize() payload — possible object injection
    unserialize($row->data);
//  ^^^^^^^^^^^^^^^^^^^^^^^ TaintedUnserialize: Tainted unserialize() payload — possible object injection
}

function untypedKeep($row) { return $row; }

function untypedOtherProp(object $row): void {
    $row->cid = (string) $_GET['cid'];
    $copy = untypedKeep($row);
    unserialize($copy->data);
}

function untypedSameProp(object $row): void {
    $row->data = (string) $_GET['d'];
    $copy = untypedKeep($row);
    unserialize($copy->data);
//  ^^^^^^^^^^^^^^^^^^^^^^^^ TaintedUnserialize: Tainted unserialize() payload — possible object injection
}

final class Backend {
    public function __construct(private PDO $pdo) {}

    /** @param list<string> $cids */
    public function getMultiple(array $cids): array {
        $map = [];
        foreach ($cids as $cid) {
            $map[strtolower($cid)] = $cid;
        }
        $cache = [];
        foreach ($this->pdo->query('SELECT cid, data FROM cache')->fetchAll(PDO::FETCH_OBJ) as $item) {
            $item->cid = $map[$item->cid];
            $item = $this->prepareItem($item);
            if ($item) {
                $cache[$item->cid] = $item;
            }
        }
        return $cache;
    }

    protected function prepareItem($cache) {
        if (!isset($cache->data)) {
            return false;
        }
        $cache->data = unserialize($cache->data);
        return $cache;
    }
}

function cacheIdsFromRequest(Backend $backend): void {
    $backend->getMultiple([(string) $_GET['cid']]);
}
