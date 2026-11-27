===description===
Drupal 7.31's `expandArguments()` builds placeholders from the keys of an array argument,
which the request chooses, and the query reaches `PDO::prepare()` through `parent::prepare()`
(SA-CORE-2014-005, Drupalgeddon). The fixed release is `drupal_expand_arguments_fixed.phpt`.
===config===
<mir>
  <issueHandlers>
    <MethodSignatureMismatch errorLevel="suppress"/>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <MixedMethodCall errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingPropertyType errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
class DatabaseConnection extends PDO {
    public function query($query, array $args = array(), $options = array()) {
        $this->expandArguments($query, $args);
        $stmt = $this->prepareQuery($query);
        $stmt->execute($args);
        return $stmt;
    }

    public function prepareQuery($query) {
        return parent::prepare($query);
    }

    protected function expandArguments(&$query, &$args) {
        $modified = FALSE;
        foreach (array_filter($args, 'is_array') as $key => $data) {
            $new_keys = array();
            foreach ($data as $i => $value) {
                $new_keys[$key . '_' . $i] = $value;
            }
            $query = preg_replace('#' . $key . '\b#', implode(', ', array_keys($new_keys)), $query);
            unset($args[$key]);
            $args += $new_keys;
            $modified = TRUE;
        }
        return $modified;
    }
}

class Database {
    public static function getConnection(): DatabaseConnection {
        return new DatabaseConnection('mysql:host=localhost');
    }
}

function db_query($query, array $args = array(), array $options = array()) {
    return Database::getConnection()->query($query, $args, $options);
}

function user_login_authenticate_validate($form, &$form_state) {
    db_query('SELECT uid FROM {users} WHERE name = :name AND status = 1', array(':name' => $_POST['name']));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
}
