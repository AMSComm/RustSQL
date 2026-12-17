use super::{escape_sql_literal, pattern_to_like, Dialect};

pub struct PostgresDialect {
    pub version_num: u32,
    pub is_modern: bool,
}

impl PostgresDialect {
    pub fn new(version_num: u32, is_modern: bool) -> Self {
        Self {
            version_num,
            is_modern,
        }
    }

    fn persistence_expr() -> &'static str {
        "CASE c.relpersistence \
            WHEN 'p' THEN 'permanent' \
            WHEN 'u' THEN 'unlogged' \
            WHEN 't' THEN 'temporary' \
            ELSE '' \
         END AS \"Persistence\""
    }

    fn build_class_list_query(
        &self,
        relkinds: &str,
        type_case: &str,
        include_am: bool,
        pattern: Option<&str>,
        verbose: bool,
    ) -> String {
        let mut select_cols = format!(
            "n.nspname AS \"Schema\", \
             c.relname AS \"Name\", \
             {} AS \"Type\", \
             pg_catalog.pg_get_userbyid(c.relowner) AS \"Owner\"",
            type_case
        );
        let mut joins = String::from(
            "FROM pg_catalog.pg_class c \
             LEFT JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace",
        );

        if verbose {
            select_cols.push_str(", ");
            select_cols.push_str(Self::persistence_expr());
            if include_am && self.version_num >= 120000 {
                select_cols.push_str(", am.amname AS \"Access method\"");
                joins.push_str(" LEFT JOIN pg_catalog.pg_am am ON am.oid = c.relam");
            }
            select_cols.push_str(
                ", pg_catalog.pg_size_pretty(pg_catalog.pg_table_size(c.oid)) AS \"Size\", \
                 pg_catalog.obj_description(c.oid, 'pg_class') AS \"Description\"",
            );
        }

        let has_explicit_schema = pattern.is_some_and(|p| p.contains('.'));
        let system_filter = if has_explicit_schema {
            ""
        } else {
            " AND n.nspname !~ '^pg_' AND n.nspname <> 'information_schema'"
        };

        let base = format!(
            "SELECT {} {} WHERE c.relkind IN ({}){}",
            select_cols, joins, relkinds, system_filter
        );
        apply_pattern(&base, pattern, "n.nspname", "c.relname")
    }
}

impl Dialect for PostgresDialect {
    fn dialect_name(&self) -> &'static str {
        if self.is_modern {
            "PostgreSQL (Modern 12+)"
        } else {
            "PostgreSQL (Legacy 8.x-11)"
        }
    }

    fn has_external_support(&self) -> bool {
        false
    }

    fn list_databases_query(&self, pattern: Option<&str>, verbose: bool) -> String {
        let base = if verbose {
            "SELECT \
                d.datname AS \"Name\", \
                pg_catalog.pg_get_userbyid(d.datdba) AS \"Owner\", \
                pg_catalog.pg_encoding_to_char(d.encoding) AS \"Encoding\", \
                d.datcollate AS \"Collate\", \
                d.datctype AS \"Ctype\", \
                pg_catalog.array_to_string(d.datacl, E'\\n') AS \"Access privileges\", \
                CASE WHEN pg_catalog.has_database_privilege(d.datname, 'CONNECT') \
                    THEN pg_catalog.pg_size_pretty(pg_catalog.pg_database_size(d.datname)) \
                    ELSE 'No Access' \
                END AS \"Size\", \
                t.spcname AS \"Tablespace\", \
                pg_catalog.shobj_description(d.oid, 'pg_database') AS \"Description\" \
             FROM pg_catalog.pg_database d \
             JOIN pg_catalog.pg_tablespace t ON d.dattablespace = t.oid"
        } else {
            "SELECT \
                d.datname AS \"Name\", \
                pg_catalog.pg_get_userbyid(d.datdba) AS \"Owner\", \
                pg_catalog.pg_encoding_to_char(d.encoding) AS \"Encoding\", \
                d.datcollate AS \"Collate\", \
                d.datctype AS \"Ctype\", \
                pg_catalog.array_to_string(d.datacl, E'\\n') AS \"Access privileges\" \
             FROM pg_catalog.pg_database d"
        };

        if let Some(p) = pattern {
            let pat = pattern_to_like(p);
            format!("{} WHERE d.datname ILIKE '{}' ORDER BY 1;", base, pat)
        } else {
            format!("{} ORDER BY 1;", base)
        }
    }

    fn list_schemas_query(&self, pattern: Option<&str>, verbose: bool) -> String {
        let base = if verbose {
            "SELECT \
                n.nspname AS \"Name\", \
                pg_catalog.pg_get_userbyid(n.nspowner) AS \"Owner\", \
                pg_catalog.array_to_string(n.nspacl, E'\\n') AS \"Access privileges\", \
                pg_catalog.obj_description(n.oid, 'pg_namespace') AS \"Description\" \
             FROM pg_catalog.pg_namespace n \
             WHERE n.nspname !~ '^pg_' AND n.nspname <> 'information_schema'"
        } else {
            "SELECT \
                n.nspname AS \"Name\", \
                pg_catalog.pg_get_userbyid(n.nspowner) AS \"Owner\" \
             FROM pg_catalog.pg_namespace n \
             WHERE n.nspname !~ '^pg_' AND n.nspname <> 'information_schema'"
        };

        if let Some(p) = pattern {
            let pat = pattern_to_like(p);
            format!("{} AND n.nspname ILIKE '{}' ORDER BY 1;", base, pat)
        } else {
            format!("{} ORDER BY 1;", base)
        }
    }

    fn list_relations_query(&self, pattern: Option<&str>, verbose: bool) -> String {
        let (relkinds, type_case) = if self.is_modern {
            (
                "'r', 'p', 'v', 'm', 'S', 'f'",
                "CASE c.relkind \
                    WHEN 'r' THEN 'table' \
                    WHEN 'p' THEN 'partitioned table' \
                    WHEN 'v' THEN 'view' \
                    WHEN 'm' THEN 'materialized view' \
                    WHEN 'S' THEN 'sequence' \
                    WHEN 'f' THEN 'foreign table' \
                    ELSE 'other' \
                 END",
            )
        } else {
            (
                "'r', 'v', 'm', 'S', 'f'",
                "CASE c.relkind \
                    WHEN 'r' THEN 'table' \
                    WHEN 'v' THEN 'view' \
                    WHEN 'm' THEN 'materialized view' \
                    WHEN 'S' THEN 'sequence' \
                    WHEN 'f' THEN 'foreign table' \
                    ELSE 'other' \
                 END",
            )
        };
        self.build_class_list_query(relkinds, type_case, true, pattern, verbose)
    }

    fn list_tables_query(&self, pattern: Option<&str>, verbose: bool) -> String {
        if self.is_modern {
            self.build_class_list_query(
                "'r', 'p', 'f'",
                "CASE c.relkind \
                    WHEN 'r' THEN 'table' \
                    WHEN 'p' THEN 'partitioned table' \
                    WHEN 'f' THEN 'foreign table' \
                    ELSE 'other' \
                 END",
                true,
                pattern,
                verbose,
            )
        } else {
            // Legacy PG (no partitioned tables 'p' in relkind)
            self.build_class_list_query(
                "'r', 'f'",
                "CASE c.relkind \
                    WHEN 'r' THEN 'table' \
                    WHEN 'f' THEN 'foreign table' \
                    ELSE 'other' \
                 END",
                false,
                pattern,
                verbose,
            )
        }
    }

    fn list_views_query(&self, pattern: Option<&str>, verbose: bool) -> String {
        self.build_class_list_query(
            "'v', 'm'",
            "CASE c.relkind \
                WHEN 'v' THEN 'view' \
                WHEN 'm' THEN 'materialized view' \
                ELSE 'other' \
             END",
            false,
            pattern,
            verbose,
        )
    }

    fn list_materialized_views_query(&self, pattern: Option<&str>, verbose: bool) -> String {
        self.build_class_list_query(
            "'m'",
            "'materialized view'",
            true,
            pattern,
            verbose,
        )
    }

    fn list_indexes_query(&self, pattern: Option<&str>, verbose: bool) -> String {
        let relkind_filter = if self.is_modern {
            "(c.relkind = 'i' OR c.relkind = 'I')"
        } else {
            "c.relkind = 'i'"
        };
        let type_col = "CASE c.relkind WHEN 'I' THEN 'partitioned index' ELSE 'index' END AS \"Type\"";
        let has_explicit_schema = pattern.is_some_and(|p| p.contains('.'));
        let system_filter = if has_explicit_schema {
            ""
        } else {
            " AND n.nspname !~ '^pg_' AND n.nspname <> 'information_schema'"
        };

        let base = if verbose {
            let am_col = if self.version_num >= 120000 {
                ", am.amname AS \"Access method\""
            } else {
                ""
            };
            let am_join = if self.version_num >= 120000 {
                " LEFT JOIN pg_catalog.pg_am am ON am.oid = c.relam"
            } else {
                ""
            };
            format!(
                "SELECT \
                    n.nspname AS \"Schema\", \
                    c.relname AS \"Name\", \
                    {}, \
                    pg_catalog.pg_get_userbyid(c.relowner) AS \"Owner\", \
                    c2.relname AS \"Table\", \
                    {}{}, \
                    pg_catalog.pg_size_pretty(pg_catalog.pg_table_size(c.oid)) AS \"Size\", \
                    pg_catalog.pg_get_indexdef(i.indexrelid, 0, true) AS \"Definition\", \
                    pg_catalog.obj_description(c.oid, 'pg_class') AS \"Description\" \
                 FROM pg_catalog.pg_class c \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 JOIN pg_catalog.pg_index i ON i.indexrelid = c.oid \
                 JOIN pg_catalog.pg_class c2 ON c2.oid = i.indrelid{} \
                 WHERE {}{}",
                type_col,
                Self::persistence_expr(),
                am_col,
                am_join,
                relkind_filter,
                system_filter
            )
        } else {
            format!(
                "SELECT \
                    n.nspname AS \"Schema\", \
                    c.relname AS \"Name\", \
                    {}, \
                    pg_catalog.pg_get_userbyid(c.relowner) AS \"Owner\", \
                    c2.relname AS \"Table\" \
                 FROM pg_catalog.pg_class c \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 JOIN pg_catalog.pg_index i ON i.indexrelid = c.oid \
                 JOIN pg_catalog.pg_class c2 ON c2.oid = i.indrelid \
                 WHERE {}{}",
                type_col, relkind_filter, system_filter
            )
        };

        apply_pattern(&base, pattern, "n.nspname", "c.relname")
    }

    fn list_sequences_query(&self, pattern: Option<&str>, verbose: bool) -> String {
        self.build_class_list_query("'S'", "'sequence'", false, pattern, verbose)
    }

    fn list_functions_query(&self, pattern: Option<&str>, verbose: bool) -> String {
        let has_explicit_schema = pattern.is_some_and(|p| p.contains('.'));
        let system_filter = if has_explicit_schema {
            "WHERE true"
        } else {
            "WHERE n.nspname !~ '^pg_' AND n.nspname <> 'information_schema'"
        };

        let select_from = if self.version_num >= 110000 {
            if verbose {
                "SELECT \
                    n.nspname AS \"Schema\", \
                    p.proname AS \"Name\", \
                    pg_catalog.pg_get_function_result(p.oid) AS \"Result data type\", \
                    pg_catalog.pg_get_function_arguments(p.oid) AS \"Argument data types\", \
                    CASE p.prokind \
                        WHEN 'a' THEN 'agg' \
                        WHEN 'w' THEN 'window' \
                        WHEN 'p' THEN 'proc' \
                        ELSE 'func' \
                    END AS \"Type\", \
                    CASE p.provolatile \
                        WHEN 'i' THEN 'immutable' \
                        WHEN 's' THEN 'stable' \
                        WHEN 'v' THEN 'volatile' \
                    END AS \"Volatility\", \
                    CASE p.proparallel \
                        WHEN 's' THEN 'safe' \
                        WHEN 'r' THEN 'restricted' \
                        ELSE 'unsafe' \
                    END AS \"Parallel\", \
                    pg_catalog.pg_get_userbyid(p.proowner) AS \"Owner\", \
                    CASE WHEN p.prosecdef THEN 'definer' ELSE 'invoker' END AS \"Security\", \
                    pg_catalog.array_to_string(p.proacl, E'\\n') AS \"Access privileges\", \
                    l.lanname AS \"Language\", \
                    p.prosrc AS \"Source code\", \
                    pg_catalog.obj_description(p.oid, 'pg_proc') AS \"Description\" \
                 FROM pg_catalog.pg_proc p \
                 LEFT JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
                 LEFT JOIN pg_catalog.pg_language l ON l.oid = p.prolang"
            } else {
                "SELECT \
                    n.nspname AS \"Schema\", \
                    p.proname AS \"Name\", \
                    pg_catalog.pg_get_function_result(p.oid) AS \"Result data type\", \
                    pg_catalog.pg_get_function_arguments(p.oid) AS \"Argument data types\", \
                    CASE p.prokind \
                        WHEN 'a' THEN 'agg' \
                        WHEN 'w' THEN 'window' \
                        WHEN 'p' THEN 'proc' \
                        ELSE 'func' \
                    END AS \"Type\" \
                 FROM pg_catalog.pg_proc p \
                 LEFT JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace"
            }
        } else {
            // Legacy Postgres (< 11)
            if verbose {
                "SELECT \
                    n.nspname AS \"Schema\", \
                    p.proname AS \"Name\", \
                    pg_catalog.format_type(p.prorettype, NULL) AS \"Result data type\", \
                    pg_catalog.oidvectortypes(p.proargtypes) AS \"Argument data types\", \
                    CASE WHEN p.proisagg THEN 'agg' ELSE 'func' END AS \"Type\", \
                    pg_catalog.pg_get_userbyid(p.proowner) AS \"Owner\", \
                    CASE WHEN p.prosecdef THEN 'definer' ELSE 'invoker' END AS \"Security\", \
                    l.lanname AS \"Language\", \
                    p.prosrc AS \"Source code\", \
                    pg_catalog.obj_description(p.oid, 'pg_proc') AS \"Description\" \
                 FROM pg_catalog.pg_proc p \
                 LEFT JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
                 LEFT JOIN pg_catalog.pg_language l ON l.oid = p.prolang"
            } else {
                "SELECT \
                    n.nspname AS \"Schema\", \
                    p.proname AS \"Name\", \
                    pg_catalog.format_type(p.prorettype, NULL) AS \"Result data type\", \
                    pg_catalog.oidvectortypes(p.proargtypes) AS \"Argument data types\", \
                    CASE WHEN p.proisagg THEN 'agg' ELSE 'func' END AS \"Type\" \
                 FROM pg_catalog.pg_proc p \
                 LEFT JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace"
            }
        };

        let base = format!("{} {}", select_from, system_filter);
        if let Some(p) = pattern {
            let pat = pattern_to_like(p);
            if pat.contains('.') {
                let parts: Vec<&str> = pat.splitn(2, '.').collect();
                format!(
                    "{} AND n.nspname ILIKE '{}' AND p.proname ILIKE '{}' ORDER BY 1, 2, 4;",
                    base, parts[0], parts[1]
                )
            } else {
                format!("{} AND p.proname ILIKE '{}' ORDER BY 1, 2, 4;", base, pat)
            }
        } else {
            format!("{} ORDER BY 1, 2, 4;", base)
        }
    }

    fn list_types_query(&self, pattern: Option<&str>, verbose: bool) -> String {
        let base = if verbose {
            "SELECT \
                n.nspname AS \"Schema\", \
                pg_catalog.format_type(t.oid, NULL) AS \"Name\", \
                t.typname AS \"Internal name\", \
                CASE WHEN t.typlen = -1 THEN 'var' ELSE t.typlen::text END AS \"Size\", \
                pg_catalog.array_to_string(ARRAY(SELECT e.enumlabel FROM pg_catalog.pg_enum e WHERE e.enumtypid = t.oid ORDER BY e.enumsortorder), E'\\n') AS \"Elements\", \
                pg_catalog.pg_get_userbyid(t.typowner) AS \"Owner\", \
                pg_catalog.array_to_string(t.typacl, E'\\n') AS \"Access privileges\", \
                pg_catalog.obj_description(t.oid, 'pg_type') AS \"Description\" \
             FROM pg_catalog.pg_type t \
             LEFT JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace \
             WHERE (t.typrelid = 0 OR (SELECT c.relkind = 'c' FROM pg_catalog.pg_class c WHERE c.oid = t.typrelid)) \
               AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_type el WHERE el.oid = t.typelem AND el.typarray = t.oid) \
               AND n.nspname !~ '^pg_' AND n.nspname <> 'information_schema'"
        } else {
            "SELECT \
                n.nspname AS \"Schema\", \
                pg_catalog.format_type(t.oid, NULL) AS \"Name\", \
                pg_catalog.obj_description(t.oid, 'pg_type') AS \"Description\" \
             FROM pg_catalog.pg_type t \
             LEFT JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace \
             WHERE (t.typrelid = 0 OR (SELECT c.relkind = 'c' FROM pg_catalog.pg_class c WHERE c.oid = t.typrelid)) \
               AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_type el WHERE el.oid = t.typelem AND el.typarray = t.oid) \
               AND n.nspname !~ '^pg_' AND n.nspname <> 'information_schema'"
        };

        if let Some(p) = pattern {
            let pat = pattern_to_like(p);
            if pat.contains('.') {
                let parts: Vec<&str> = pat.splitn(2, '.').collect();
                format!(
                    "{} AND n.nspname ILIKE '{}' AND pg_catalog.format_type(t.oid, NULL) ILIKE '{}' ORDER BY 1, 2;",
                    base, parts[0], parts[1]
                )
            } else {
                format!("{} AND pg_catalog.format_type(t.oid, NULL) ILIKE '{}' ORDER BY 1, 2;", base, pat)
            }
        } else {
            format!("{} ORDER BY 1, 2;", base)
        }
    }

    fn list_privileges_query(&self, pattern: Option<&str>) -> String {
        let base = "SELECT \
            n.nspname AS \"Schema\", \
            c.relname AS \"Name\", \
            CASE c.relkind \
                WHEN 'r' THEN 'table' \
                WHEN 'v' THEN 'view' \
                WHEN 'm' THEN 'materialized view' \
                WHEN 'S' THEN 'sequence' \
                WHEN 'f' THEN 'foreign table' \
                WHEN 'p' THEN 'partitioned table' \
                ELSE 'other' \
            END AS \"Type\", \
            pg_catalog.array_to_string(c.relacl, E'\\n') AS \"Access privileges\" \
         FROM pg_catalog.pg_class c \
         LEFT JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE c.relkind IN ('r', 'v', 'm', 'S', 'f', 'p') \
           AND n.nspname !~ '^pg_' AND n.nspname <> 'information_schema'";

        apply_pattern(base, pattern, "n.nspname", "c.relname")
    }

    fn list_extensions_query(&self, pattern: Option<&str>) -> Option<String> {
        let base = "SELECT \
            e.extname AS \"Name\", \
            e.extversion AS \"Version\", \
            n.nspname AS \"Schema\", \
            c.description AS \"Description\" \
         FROM pg_catalog.pg_extension e \
         LEFT JOIN pg_catalog.pg_namespace n ON n.oid = e.extnamespace \
         LEFT JOIN pg_catalog.pg_description c ON c.objoid = e.oid AND c.classoid = 'pg_catalog.pg_extension'::pg_catalog.regclass";

        let sql = if let Some(p) = pattern {
            let pat = pattern_to_like(p);
            format!("{} WHERE e.extname ILIKE '{}' ORDER BY 1;", base, pat)
        } else {
            format!("{} ORDER BY 1;", base)
        };
        Some(sql)
    }

    fn list_extension_objects_query(&self, pattern: Option<&str>) -> Option<String> {
        let base = "SELECT \
            e.extname AS \"Extension\", \
            pg_catalog.pg_describe_object(d.classid, d.objid, 0) AS \"Object description\" \
         FROM pg_catalog.pg_depend d \
         JOIN pg_catalog.pg_extension e ON e.oid = d.refobjid \
         WHERE d.refclassid = 'pg_catalog.pg_extension'::pg_catalog.regclass \
           AND d.deptype = 'e'";

        let sql = if let Some(p) = pattern {
            let pat = pattern_to_like(p);
            format!("{} AND e.extname ILIKE '{}' ORDER BY 1, 2;", base, pat)
        } else {
            format!("{} ORDER BY 1, 2;", base)
        };
        Some(sql)
    }

    fn show_function_query(&self, name: &str) -> String {
        let col = if self.version_num >= 80400 {
            "pg_catalog.pg_get_functiondef(p.oid)"
        } else {
            "p.prosrc"
        };
        let clean_name = escape_sql_literal(name);
        if clean_name.contains('.') {
            let parts: Vec<&str> = clean_name.splitn(2, '.').collect();
            format!(
                "SELECT {} \
                 FROM pg_catalog.pg_proc p \
                 JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
                 WHERE n.nspname ILIKE '{}' AND p.proname ILIKE '{}' \
                 LIMIT 1;",
                col, parts[0], parts[1]
            )
        } else {
            format!(
                "SELECT {} \
                 FROM pg_catalog.pg_proc p \
                 JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
                 WHERE p.proname ILIKE '{}' \
                   AND n.nspname NOT IN ('pg_catalog', 'information_schema') \
                 ORDER BY (n.nspname = 'public') DESC \
                 LIMIT 1;",
                col, clean_name
            )
        }
    }

    fn list_users_query(&self, pattern: Option<&str>, verbose: bool) -> String {
        if self.version_num >= 80100 {
            let bypass_rls = if self.version_num >= 90500 {
                ", CASE WHEN r.rolbypassrls THEN 'Bypass RLS' ELSE NULL END"
            } else {
                ""
            };
            let desc_col = if verbose && self.version_num >= 80200 {
                ", pg_catalog.shobj_description(r.oid, 'pg_authid') AS \"Description\""
            } else {
                ""
            };
            let filter = if let Some(p) = pattern {
                format!(" WHERE r.rolname ILIKE '{}'", pattern_to_like(p))
            } else {
                String::new()
            };

            format!(
                "SELECT \
                    r.rolname AS \"Role name\", \
                    pg_catalog.array_to_string(ARRAY[ \
                        CASE WHEN r.rolsuper THEN 'Superuser' ELSE NULL END, \
                        CASE WHEN r.rolinherit THEN NULL ELSE 'No inheritance' END, \
                        CASE WHEN r.rolcreaterole THEN 'Create role' ELSE NULL END, \
                        CASE WHEN r.rolcreatedb THEN 'Create DB' ELSE NULL END, \
                        CASE WHEN NOT r.rolcanlogin THEN 'Cannot login' ELSE NULL END, \
                        CASE WHEN r.rolreplication THEN 'Replication' ELSE NULL END{} \
                    ], ', ') AS \"Attributes\", \
                    pg_catalog.array_to_string(ARRAY( \
                        SELECT m.rolname \
                        FROM pg_catalog.pg_auth_members am \
                        JOIN pg_catalog.pg_roles m ON am.roleid = m.oid \
                        WHERE am.member = r.oid \
                        ORDER BY 1 \
                    ), ', ') AS \"Member of\"{} \
                 FROM pg_catalog.pg_roles r{} \
                 ORDER BY 1;",
                bypass_rls, desc_col, filter
            )
        } else {
            let filter = if let Some(p) = pattern {
                format!(" WHERE usename ILIKE '{}'", pattern_to_like(p))
            } else {
                String::new()
            };
            format!(
                "SELECT \
                    usename AS \"Role name\", \
                    CASE WHEN usesuper THEN 'yes' ELSE 'no' END AS \"Superuser\", \
                    CASE WHEN usecreatedb THEN 'yes' ELSE 'no' END AS \"Create DB\" \
                 FROM pg_user{} \
                 ORDER BY 1;",
                filter
            )
        }
    }

    fn describe_table_query(&self, schema: Option<&str>, table: &str, verbose: bool) -> String {
        let tbl = escape_sql_literal(table);
        let schema_filter = if let Some(s) = schema {
            let sch = escape_sql_literal(s);
            format!(
                "AND (n2.nspname = lower('{}') OR n2.nspname = '{}' OR n2.nspname ILIKE '{}')",
                sch, sch, sch
            )
        } else {
            "AND (n2.nspname NOT LIKE 'pg_temp_%' OR pg_catalog.pg_table_is_visible(c2.oid))".to_string()
        };

        let collation_col = if self.version_num >= 90100 {
            ", COALESCE(CASE WHEN a.attcollation <> 0 AND a.attcollation <> t.typcollation THEN coll.collname ELSE '' END, '') AS \"Collation\""
        } else {
            ""
        };
        let collation_joins = if self.version_num >= 90100 {
            " LEFT JOIN pg_catalog.pg_type t ON t.oid = a.atttypid \
              LEFT JOIN pg_catalog.pg_collation coll ON coll.oid = a.attcollation"
        } else {
            ""
        };

        let default_expr = if self.version_num >= 120000 {
            "CASE \
                WHEN a.attidentity = 'a' THEN 'generated always as identity' \
                WHEN a.attidentity = 'd' THEN 'generated by default as identity' \
                WHEN a.attgenerated = 's' THEN 'generated always as (' || pg_catalog.pg_get_expr(d.adbin, d.adrelid) || ') stored' \
                ELSE COALESCE(pg_catalog.pg_get_expr(d.adbin, d.adrelid), '') \
             END AS \"Default\""
        } else if self.version_num >= 100000 {
            "CASE \
                WHEN a.attidentity = 'a' THEN 'generated always as identity' \
                WHEN a.attidentity = 'd' THEN 'generated by default as identity' \
                ELSE COALESCE(pg_catalog.pg_get_expr(d.adbin, d.adrelid), '') \
             END AS \"Default\""
        } else {
            "COALESCE(pg_catalog.pg_get_expr(d.adbin, d.adrelid), '') AS \"Default\""
        };

        let verbose_cols = if verbose {
            let compression_col = if self.version_num >= 140000 {
                ", CASE a.attcompression \
                    WHEN 'p' THEN 'pglz' \
                    WHEN 'l' THEN 'lz4' \
                    ELSE '' \
                 END AS \"Compression\""
            } else {
                ""
            };
            format!(
                ", CASE a.attstorage \
                    WHEN 'p' THEN 'plain' \
                    WHEN 'e' THEN 'external' \
                    WHEN 'm' THEN 'main' \
                    WHEN 'x' THEN 'extended' \
                    ELSE '' \
                 END AS \"Storage\"{}, \
                 COALESCE(NULLIF(a.attstattarget, -1)::text, '') AS \"Stats target\", \
                 pg_catalog.col_description(a.attrelid, a.attnum) AS \"Description\"",
                compression_col
            )
        } else {
            String::new()
        };

        format!(
            "SELECT \
                a.attname AS \"Column\", \
                pg_catalog.format_type(a.atttypid, a.atttypmod) AS \"Type\"{}, \
                CASE WHEN a.attnotnull THEN 'not null' ELSE '' END AS \"Nullable\", \
                {}{} \
             FROM pg_catalog.pg_attribute a \
             LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum{} \
             WHERE a.attrelid = ( \
                 SELECT c2.oid \
                 FROM pg_catalog.pg_class c2 \
                 JOIN pg_catalog.pg_namespace n2 ON n2.oid = c2.relnamespace \
                 WHERE (c2.relname = lower('{}') OR c2.relname = '{}' OR c2.relname ILIKE '{}') \
                   {} \
                   AND c2.relkind <> 't' \
                 ORDER BY \
                    CASE WHEN n2.nspname IN ('pg_catalog', 'information_schema') THEN 1 ELSE 0 END, \
                    CASE WHEN pg_catalog.pg_table_is_visible(c2.oid) THEN 0 ELSE 1 END, \
                    CASE WHEN c2.relname = lower('{}') THEN 0 WHEN c2.relname = '{}' THEN 1 ELSE 2 END, \
                    c2.oid \
                 LIMIT 1 \
             ) \
               AND a.attnum > 0 AND NOT a.attisdropped \
             ORDER BY a.attnum;",
            collation_col,
            default_expr,
            verbose_cols,
            collation_joins,
            tbl,
            tbl,
            tbl,
            schema_filter,
            tbl,
            tbl
        )
    }

    fn describe_external_table_query(&self, _schema: Option<&str>, _table: &str) -> Option<String> {
        None
    }

    fn list_external_tables_query(&self, _pattern: Option<&str>) -> Option<String> {
        None
    }

    fn list_external_partitions_query(&self, _schema: Option<&str>, _table: &str) -> Option<String> {
        None
    }

    fn list_datashares_query(&self) -> Option<&'static str> {
        None
    }
}

fn apply_pattern(base: &str, pattern: Option<&str>, schema_col: &str, name_col: &str) -> String {
    if let Some(p) = pattern {
        let pat = pattern_to_like(p);
        if pat.contains('.') {
            let parts: Vec<&str> = pat.splitn(2, '.').collect();
            format!(
                "{} AND {} ILIKE '{}' AND {} ILIKE '{}' ORDER BY 1, 2;",
                base, schema_col, parts[0], name_col, parts[1]
            )
        } else {
            format!("{} AND {} ILIKE '{}' ORDER BY 1, 2;", base, name_col, pat)
        }
    } else {
        format!("{} ORDER BY 1, 2;", base)
    }
}
