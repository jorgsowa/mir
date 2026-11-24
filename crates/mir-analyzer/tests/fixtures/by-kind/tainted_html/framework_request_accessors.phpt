===description===
Request accessors of Yii, CodeIgniter 3 and 4, CakePHP, Laminas and Joomla return client
data. Accessors returning server state (`getMethod()`, `ip_address()`) don't, nor does
Joomla's `Input::get()`, which keeps only `[A-Za-z0-9._-]` unless given another filter.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace yii\web { class Request { public function get($name = null) {} public function getQueryParam($name) {} public function getIsAjax() {} } }
namespace CodeIgniter\HTTP { class IncomingRequest { public function getGet($index = null) {} public function getMethod() {} } }
namespace Cake\Http { class ServerRequest { public function getData($name = null) {} public function getMethod() {} } }
namespace Laminas\Http { class Request { public function getQuery($name = null) {} public function getMethod() {} } }
namespace Joomla\Input { class Input { public function get($name, $default = null, $filter = 'cmd') {} public function getString($name) {} } }
namespace {
class CI_Input { public function post($index = null) {} public function ip_address() {} }

function yii(yii\web\Request $r): void {
    echo $r->get('a');
//  ^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo $r->getQueryParam('a');
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo $r->getIsAjax();
}

function codeigniter(CodeIgniter\HTTP\IncomingRequest $r, CI_Input $input): void {
    echo $r->getGet('a');
//  ^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo $r->getMethod();
    echo $input->post('a');
//  ^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo $input->ip_address();
}

function cake(Cake\Http\ServerRequest $r): void {
    echo $r->getData('a');
//  ^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo $r->getMethod();
}

function laminas(Laminas\Http\Request $r): void {
    echo $r->getQuery('a');
//  ^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo $r->getMethod();
}

function joomla(Joomla\Input\Input $input): void {
    echo $input->getString('a');
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedHtml: Tainted HTML output — possible XSS
    echo $input->get('a');
}
}
