===description===
Archive, XML document and temporary file APIs open the path they're given: `ZipArchive::open()`,
`extractTo()` and `addFile()`, `DOMDocument::load()` and `loadHTMLFile()`, `XMLReader::open()`,
`new Phar()`, `tempnam()`, `bzopen()`, and `set_include_path()` choosing where includes look.
A literal or `basename()`-confined path isn't reported, nor are existence checks and file
digests, which only reveal whether a file exists or its hash.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function zip(): void {
    $zip = new ZipArchive();
    $zip->open((string) $_GET['archive']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
    $zip->extractTo((string) $_GET['dir']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
    $zip->addFile((string) $_GET['file']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
    $zip->open('/srv/data/' . basename((string) $_GET['archive']));
    $zip->extractTo('/srv/out');
}

function documents(): void {
    $doc = new DOMDocument();
    $doc->load((string) $_GET['xml']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
    $doc->loadHTMLFile((string) $_GET['html']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
    $doc->load('/srv/data/feed.xml');
    $reader = new XMLReader();
    $reader->open((string) $_GET['xml']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
}

function archives(): void {
    new Phar((string) $_GET['phar']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
    new PharData((string) $_GET['tar']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
    tempnam((string) $_GET['dir'], 'up');
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
    bzopen((string) $_GET['bz'], 'r');
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
    set_include_path((string) $_GET['path']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedFile: Tainted file path — possible path traversal
    tempnam(sys_get_temp_dir(), 'up');
}

function metadata(): void {
    if (file_exists((string) $_GET['f']) && is_file((string) $_GET['f'])) {
        echo filesize((string) $_GET['f']) > 0 ? 'yes' : 'no';
    }
    echo md5_file((string) $_GET['f']) === '' ? 'a' : 'b';
}
