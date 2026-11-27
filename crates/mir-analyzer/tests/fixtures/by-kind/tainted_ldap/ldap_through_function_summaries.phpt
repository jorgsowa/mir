===description===
A filter or DN a helper builds from its parameter is reported where a caller passes request
data, and a helper returning request data taints the filter its caller builds. A helper
that escapes its parameter with `ldap_escape()` clears it for its callers.
===config===
<mir>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function findUser(LDAP\Connection $ldap, string $uid): void {
    ldap_search($ldap, 'dc=example,dc=com', '(uid=' . $uid . ')');
}

function findEscaped(LDAP\Connection $ldap, string $uid): void {
    ldap_search($ldap, 'dc=example,dc=com', '(uid=' . ldap_escape($uid, '', LDAP_ESCAPE_FILTER) . ')');
}

function requestedUnit(): string {
    return (string) $_GET['unit'];
}

function passed(LDAP\Connection $ldap): void {
    findUser($ldap, (string) $_GET['user']);
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedLdap: Tainted LDAP query — possible LDAP injection
    findEscaped($ldap, (string) $_GET['user']);
}

function returned(LDAP\Connection $ldap): void {
    ldap_list($ldap, 'ou=' . requestedUnit() . ',dc=example,dc=com', '(objectClass=*)');
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedLdap: Tainted LDAP query — possible LDAP injection
}
