===description===
A Joomla list model's `filter.*` and `list.*` state is filled from the request; the list
keys `populateState()` checks against an allowlist or casts aren't sources, nor are keys a
model's own `populateState()` sets from a filtered read (an `int` or `cmd` type). Query builder
clauses take raw SQL. `quote()` and `quoteName()` make a value safe, `escape()` only
between quotes, so an escaped value starting a clause or following `=` is reported.
===config===
<mir>
  <issueHandlers>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedArgument errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
namespace Joomla\CMS\MVC\Model {
    class ListModel {
        public function getState($property = null, $default = null) {}
        public function setState($property, $value = null) {}
        public function getUserStateFromRequest($key, $request, $default = null, $type = 'none') {}
        protected function populateState() {}
    }
}
namespace Joomla\Database {
    abstract class DatabaseDriver {
        public function quote($text, $escape = true) {}
        public function quoteName($name) {}
        abstract public function escape($text, $extra = false);
    }
    class DatabaseQuery {
        public function where($conditions) { return $this; }
        public function order($columns) { return $this; }
    }
}
namespace {
class FieldsModel extends Joomla\CMS\MVC\Model\ListModel {
    protected function populateState() {
        $context = $this->getUserStateFromRequest('com_fields.context', 'context', 'com_content.article', 'CMD');
        $this->setState('filter.context', $context);
        $this->setState('filter.raw', $this->getUserStateFromRequest('com_fields.raw', 'raw'));
    }

    public function getListQuery(Joomla\Database\DatabaseDriver $db, Joomla\Database\DatabaseQuery $query): Joomla\Database\DatabaseQuery {
        $query->order($db->escape($this->getState('list.fullordering', 'a.ordering')));
//                    ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ UnquotedSqlEscape: Quote-escaped request data placed in SQL outside quotes — escaping quotes doesn't stop injection there
        $query->order($db->escape($this->getState('list.ordering')) . ' ' . $db->escape($this->getState('list.direction')));
        $query->where('a.title = ' . $this->getState('filter.search'));
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
        $query->where('a.state = ' . $db->escape($this->getState('filter.state')));
//                                   ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ UnquotedSqlEscape: Quote-escaped request data placed in SQL outside quotes — escaping quotes doesn't stop injection there
        $query->where('a.title LIKE ' . $db->quote('%' . $db->escape($this->getState('filter.search'), true) . '%'));
        $query->where($db->quoteName($this->getState('filter.column')) . ' = 1');
        $query->where("a.note = '" . $db->escape($this->getState('filter.note')) . "'");
        $query->where('a.id = ' . (int) $this->getState('filter.id'));
        $query->where('a.context = ' . $this->getState('filter.context'));
        $query->where('a.raw = ' . $this->getState('filter.raw'));
//      ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
        $languages = (array) $this->getState('filter.language');
        foreach ($languages as $key => $language) {
            $languages[$key] = $db->quote($language);
        }
        $query->where('a.language IN (' . implode(',', $languages) . ')');
        return $query;
    }
}
}
