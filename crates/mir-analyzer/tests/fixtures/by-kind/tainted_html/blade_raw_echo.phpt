===description===
Blade's `{!! … !!}` prints without escaping, so request data in it, read with
`request()`, a superglobal or a request object, is XSS in a `.blade.php` template.
Escaped `{{ … }}` echoes, escaped values, view variables and `@{!! … !!}` (printed
literally) aren't reported, nor is the same text in a plain `.php` file.
===config===
<mir>
  <frameworks>
    <framework name="laravel"/>
  </frameworks>
</mir>
===file:resources/views/show.blade.php===
<h1>{{ request('q') }}</h1>
<p>{!! $body !!}</p>
<p>{!! request('q') !!}</p>
// ^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
<p>{!! e(request('q')) !!}</p>
<p>@{!! request('raw') !!}</p>
<p>{!!
// ^ +2:3 TaintedHtml: Tainted HTML output — possible XSS
    $_GET['x']
!!}</p>
===file:resources/views/plain.php===
<p>{!! request('q') !!}</p>
