===description===
Without `taintCliInput`, command-line input is the operator's own and isn't reported.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <PossiblyInvalidArrayAccess errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
system('ls ' . $argv[1]);
system('ls ' . $_SERVER['argv'][1]);
$opts = getopt('d:');
system('ls ' . $opts['d']);
system('ls ' . readline('dir? '));
