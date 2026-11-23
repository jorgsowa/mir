===description===
Fixed text at the start or end of a dynamic function name confines it to names no builtin has,
so input picks only among the program's own hook functions. Text a builtin shares still lets
input reach that builtin.
===config===
<mir>
  <issueHandlers>
    <MixedAssignment errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function suffixed(): void { $f = $_GET['type'] . '_last_viewed'; $f(); }
//                               ^^^^^^^^^^^^^ MixedArrayAccess: Array access on mixed type
function prefixed(): void { $f = 'my_hook_' . $_GET['x']; $f(); }
//                                            ^^^^^^^^^^ MixedArrayAccess: Array access on mixed type
function interpolated(): void { $f = "{$_GET['x']}_form_alter"; $f(); }
//                                     ^^^^^^^^^^ MixedArrayAccess: Array access on mixed type
function leadingBackslash(): void { $f = '\\' . $_GET['x']; $f(); }
//                                              ^^^^^^^^^^ MixedArrayAccess: Array access on mixed type
//                                                          ^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
function sharedPrefix(): void { $f = 'shell_' . $_GET['x']; $f(); }
//                                              ^^^^^^^^^^ MixedArrayAccess: Array access on mixed type
//                                                          ^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
function sharedSuffix(): void { $f = $_GET['x'] . '_exec'; $f(); }
//                                   ^^^^^^^^^^ MixedArrayAccess: Array access on mixed type
//                                                         ^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
function staticMethod(): void { $f = $_GET['x'] . '::create'; $f(); }
//                                   ^^^^^^^^^^ MixedArrayAccess: Array access on mixed type
//                                                            ^^^^ TaintedCallable: Tainted callable — user input chooses the code that runs
