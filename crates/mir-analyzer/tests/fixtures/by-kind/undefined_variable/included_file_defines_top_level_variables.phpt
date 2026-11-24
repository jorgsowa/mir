===description===
An include runs the target's top-level code in the including scope, so the
variables it assigns are defined after it. A target built from a `define()`d
constant and a top-level variable holding one of several literals loads each of
them; a variable only some of them assign, or one assigned on some paths, is
possibly undefined. Variables of a target included from a function stay in
that function.
===file:index.php===
<?php
define('ROOT', './');
$name = 'one.php';
if (rand(0, 1)) {
    $name = 'two.php';
}
require ROOT . "parts/{$name}";
echo $shared;
echo $onlyOne;
//   ^^^^^^^^ PossiblyUndefinedVariable: Variable $onlyOne might not be defined
require __DIR__ . '/parts/config.php';
echo $title;
echo $maybe;
//   ^^^^^^ PossiblyUndefinedVariable: Variable $maybe might not be defined

function render(): void {
    require __DIR__ . '/parts/view.php';
    echo $local;
}
echo $local;
//   ^^^^^^ UndefinedVariable: Variable $local is not defined
===file:parts/one.php===
<?php
$shared = 'a';
$onlyOne = 'b';
===file:parts/two.php===
<?php
$shared = 'c';
===file:parts/config.php===
<?php
$title = 'Home';
if (rand(0, 1)) {
    $maybe = 'x';
}
===file:parts/view.php===
<?php
$local = 'v';
