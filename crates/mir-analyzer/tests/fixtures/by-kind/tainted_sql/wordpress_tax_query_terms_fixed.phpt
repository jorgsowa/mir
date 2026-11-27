===description===
WordPress 5.8.3 casts a clause's `terms` to integer IDs with `wp_parse_id_list()` unless
its field is `slug` or `name` (CVE-2022-21661). Known miss: the report stays, since
`transform_query()` keeps `terms` when `$query['field'] === $resulting_field`, and the
summary can't tell that the slug/name branch never passes a matching field. The
vulnerable release is `wordpress_tax_query_terms_vulnerable.phpt`.
===config===
<mir>
  <frameworks>
    <framework name="wordpress"/>
  </frameworks>
  <issueHandlers>
    <MixedArgument errorLevel="suppress"/>
    <MixedArrayAccess errorLevel="suppress"/>
    <MixedArrayOffset errorLevel="suppress"/>
    <MixedAssignment errorLevel="suppress"/>
    <MixedOperand errorLevel="suppress"/>
    <MissingParamType errorLevel="suppress"/>
    <MissingReturnType errorLevel="suppress"/>
    <MissingPropertyType errorLevel="suppress"/>
    <UnusedParam errorLevel="suppress"/>
    <UnusedVariable errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
class wpdb {
    public $term_relationships = 'wp_term_relationships';
    public function get_results(string $query): array { return []; }
    public function get_col(string $query): array { return []; }
}

function esc_sql($data) {
    return addslashes((string) $data);
}

function wp_parse_id_list($list): array {
    $list = is_array($list) ? $list : preg_split('/[\s,]+/', (string) $list);
    return array_unique(array_map('intval', $list));
}

class WP_Tax_Query {
    public $queries = array();
    public $relation;
    public $primary_table;
    public $primary_id_column;

    public function __construct($tax_query) {
        $this->relation = 'AND';
        $this->queries = $this->sanitize_query($tax_query);
    }

    public function sanitize_query($queries) {
        $cleaned_query = array();
        $defaults = array('taxonomy' => '', 'terms' => array(), 'field' => 'term_id', 'operator' => 'IN', 'include_children' => true);
        foreach ($queries as $key => $query) {
            if ('relation' === $key) {
                $cleaned_query['relation'] = $query === 'OR' ? 'OR' : 'AND';
            } elseif (is_array($query) && isset($query['terms'])) {
                $cleaned_clause = array_merge($defaults, $query);
                $cleaned_clause['terms'] = (array) $cleaned_clause['terms'];
                $cleaned_query[] = $cleaned_clause;
            } elseif (is_array($query)) {
                $cleaned_query[] = $this->sanitize_query($query);
            }
        }
        return $cleaned_query;
    }

    public function get_sql($primary_table, $primary_id_column) {
        $this->primary_table = $primary_table;
        $this->primary_id_column = $primary_id_column;
        return $this->get_sql_for_query($this->queries);
    }

    protected function get_sql_for_query(&$query) {
        $where = array();
        foreach ($query as $key => &$clause) {
            if ('relation' === $key || !is_array($clause)) {
                continue;
            }
            if (isset($clause['terms'])) {
                $where[] = $this->get_sql_for_clause($clause);
            } else {
                $where[] = $this->get_sql_for_query($clause);
            }
        }
        return ' AND ( ' . implode(' AND ', $where) . ' )';
    }

    public function get_sql_for_clause(&$clause) {
        $this->clean_query($clause);
        $terms = implode(',', $clause['terms']);
        return "$this->primary_table.$this->primary_id_column IN (SELECT object_id FROM wp_term_relationships WHERE term_taxonomy_id IN ($terms))";
    }

    private function clean_query(&$query) {
        if ('slug' === $query['field'] || 'name' === $query['field']) {
            $query['terms'] = array_unique((array) $query['terms']);
        } else {
            $query['terms'] = wp_parse_id_list($query['terms']);
        }
        $this->transform_query($query, 'term_taxonomy_id');
    }

    /** @global wpdb $wpdb */
    public function transform_query(&$query, $resulting_field) {
        global $wpdb;
        if (empty($query['terms']) || $query['field'] === $resulting_field) {
            return;
        }
        $terms = implode("','", array_map('esc_sql', $query['terms']));
        $query['terms'] = $wpdb->get_col("SELECT term_taxonomy_id FROM wp_term_taxonomy WHERE slug IN ('$terms')");
        $query['field'] = $resulting_field;
    }
}

/** @global wpdb $wpdb */
function wp_ajax_filter_posts() {
    global $wpdb;
    $tax_query = new WP_Tax_Query((array) $_POST['tax_query']);
    $wpdb->get_results('SELECT * FROM wp_posts WHERE 1=1' . $tax_query->get_sql('wp_posts', 'ID'));
//  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ TaintedSql: Tainted SQL query — possible SQL injection
}
