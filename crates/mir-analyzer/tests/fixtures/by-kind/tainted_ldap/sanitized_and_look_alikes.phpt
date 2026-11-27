===description===
A value escaped with `ldap_escape()` into a variable, URL-encoded, cast to `int` or checked
with an anchored pattern can't add filter syntax. Request data as an attribute list, as the
size limit or as an entry's attribute values isn't a filter or DN.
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
function sanitized(LDAP\Connection $ldap): void {
    $uid = ldap_escape((string) $_GET['user'], '', LDAP_ESCAPE_FILTER);
    ldap_search($ldap, 'dc=example,dc=com', "(uid=$uid)");
    ldap_search($ldap, 'dc=example,dc=com', '(uidNumber=' . (int) $_GET['n'] . ')');
    ldap_search($ldap, 'dc=example,dc=com', '(cn=' . rawurlencode((string) $_GET['cn']) . ')');
    $name = (string) $_GET['name'];
    if (preg_match('/^[a-z]+$/', $name) === 1) {
        ldap_search($ldap, 'dc=example,dc=com', "(uid=$name)");
    }
}

function lookAlikes(LDAP\Connection $ldap): void {
    ldap_search($ldap, 'dc=example,dc=com', '(objectClass=person)', (array) $_GET['attrs'], 0, (int) $_GET['limit']);
    ldap_mod_replace($ldap, 'uid=admin,dc=example,dc=com', ['mail' => $_GET['mail']]);
}
