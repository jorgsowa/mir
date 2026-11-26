===description===
A `@global` tag types the global in the function or method that declares it. Another function's tag for the same name
doesn't apply there, and a function without a tag gets no type when the tags disagree.
===config===
<mir>
  <issueHandlers>
    <MissingParamType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedArrayOffset errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
/** @global bool $flags */
function one(): void {
    global $flags;
    $flags = true;
}

/** @global array $flags */
function two($k) {
    global $flags;
    return $flags[$k] ?? null;
}

function untagged($k) {
    global $flags;
    return $flags[$k] ?? null;
}

final class Settings {
    /** @global bool $flags */
    public function get($k) {
        global $flags;
        return $flags[$k] ?? null;
//             ^^^^^^^^^^ InvalidArrayAccess: Cannot use [] operator on non-array type 'bool'
    }
}
