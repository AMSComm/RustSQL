use super::{escape_sql_literal, pattern_to_like, Dialect};

pub struct RedshiftDialect;

impl Dialect for RedshiftDialect {
    fn dialect_name(&self) -> &'static str {
        "Amazon Redshift (Lakehouse & Spectrum Enabled)"
    }

    fn has_external_support(&self) -> bool {
        true
    }

    fn list_databases_query(&self, pattern: Option<&str>, verbose: bool) -> String {
        // Redshift unified database view: shows local databases and datashare databases
        let base = if verbose {
            "SELECT \
                db.database_name AS \"Name\", \
                db.database_owner AS \"Owner\", \
                db.database_type AS \"Type\", \
                db.database_isolation_level AS \"Isolation Level\", \
                pg_catalog.shobj_description(d.oid, 'pg_database') AS \"Description\" \
             FROM svv_redshift_databases db \
             LEFT JOIN pg_catalog.pg_database d ON d.datname = db.database_name"
        } else {
            "SELECT \
                db.database_name AS \"Name\", \
                db.database_owner AS \"Owner\", \
                db.database_type AS \"Type\", \
                db.database_isolation_level AS \"Isolation Level\" \
             FROM svv_redshift_databases db"
        };

        if let Some(p) = pattern {
            format!(
                "{} WHERE db.database_name ILIKE '{}' ORDER BY 1;",
                base,
                pattern_to_like(p)
            )
        } else {
            format!("{} ORDER BY 1;", base)
        }
    }

    fn list_schemas_query(&self, pattern: Option<&str>, verbose: bool) -> String {
        let base = if verbose {
            "SELECT \
                s.schema_name AS \"Name\", \
                s.schema_owner AS \"Owner\", \
                s.schema_type AS \"Type\", \
                s.source_database AS \"Source Database\", \
                pg_catalog.array_to_string(n.nspacl, E'\\n') AS \"Access privileges\", \
                pg_catalog.obj_description(n.oid, 'pg_namespace') AS \"Description\" \
             FROM svv_all_schemas s \
             LEFT JOIN pg_catalog.pg_namespace n \
               ON s.database_name = current_database() AND n.nspname = s.schema_name \
             WHERE s.schema_name NOT IN ('pg_catalog', 'information_schema', 'pg_internal') \
               AND s.schema_name NOT LIKE 'pg_temp_%'"
        } else {
            "SELECT \
                s.schema_name AS \"Name\", \
                s.schema_owner AS \"Owner\", \
                s.schema_type AS \"Type\", \
                s.source_database AS \"Source Database\" \
             FROM svv_all_schemas s \
             WHERE s.schema_name NOT IN ('pg_catalog', 'information_schema', 'pg_internal') \
               AND s.schema_name NOT LIKE 'pg_temp_%'"
        };

        if let Some(p) = pattern {
            let pat = pattern_to_like(p);
            if let Some((db_pat, schema_pat)) = pat.split_once('.') {
                format!(
                    "{} AND s.database_name ILIKE '{}' AND s.schema_name ILIKE '{}' ORDER BY s.schema_type, s.schema_name;",
                    base, db_pat, schema_pat
                )
            } else {
                format!(
                    "{} AND s.database_name = current_database() AND s.schema_name ILIKE '{}' ORDER BY s.schema_type, s.schema_name;",
                    base, pat
                )
            }
        } else {
            format!(
                "{} AND s.database_name = current_database() ORDER BY s.schema_type, s.schema_name;",
                base
            )
        }
    }

    fn list_relations_query(&self, pattern: Option<&str>, verbose: bool) -> String {
        build_svv_tables_query(
            "t.table_type IN ('TABLE', 'EXTERNAL TABLE', 'VIEW', 'MATERIALIZED VIEW', 'SECURE VIEW', 'LATE BINDING VIEW')",
            pattern,
            verbose,
        )
    }

    fn list_tables_query(&self, pattern: Option<&str>, verbose: bool) -> String {
        build_svv_tables_query(
            "t.table_type IN ('TABLE', 'EXTERNAL TABLE')",
            pattern,
            verbose,
        )
    }

    fn list_views_query(&self, pattern: Option<&str>, verbose: bool) -> String {
        build_svv_tables_query(
            "t.table_type IN ('VIEW', 'MATERIALIZED VIEW', 'SECURE VIEW', 'LATE BINDING VIEW')",
            pattern,
            verbose,
        )
    }

    fn list_materialized_views_query(&self, pattern: Option<&str>, verbose: bool) -> String {
        build_svv_tables_query("t.table_type = 'MATERIALIZED VIEW'", pattern, verbose)
    }

    fn list_indexes_query(&self, pattern: Option<&str>, verbose: bool) -> String {
        let base = if verbose {
            "SELECT \
                n.nspname AS \"Schema\", \
                c.relname AS \"Name\", \
                'index' AS \"Type\", \
                pg_catalog.pg_get_userbyid(c.relowner) AS \"Owner\", \
                c2.relname AS \"Table\", \
                pg_catalog.pg_get_indexdef(i.indexrelid, 0, true) AS \"Definition\", \
                pg_catalog.obj_description(c.oid, 'pg_class') AS \"Description\" \
             FROM pg_catalog.pg_class c \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             JOIN pg_catalog.pg_index i ON i.indexrelid = c.oid \
             JOIN pg_catalog.pg_class c2 ON c2.oid = i.indrelid \
             WHERE c.relkind = 'i' \
               AND n.nspname NOT IN ('pg_catalog', 'information_schema') \
               AND n.nspname NOT LIKE 'pg_temp_%'"
        } else {
            "SELECT \
                n.nspname AS \"Schema\", \
                c.relname AS \"Name\", \
                'index' AS \"Type\", \
                pg_catalog.pg_get_userbyid(c.relowner) AS \"Owner\", \
                c2.relname AS \"Table\" \
             FROM pg_catalog.pg_class c \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             JOIN pg_catalog.pg_index i ON i.indexrelid = c.oid \
             JOIN pg_catalog.pg_class c2 ON c2.oid = i.indrelid \
             WHERE c.relkind = 'i' \
               AND n.nspname NOT IN ('pg_catalog', 'information_schema') \
               AND n.nspname NOT LIKE 'pg_temp_%'"
        };

        apply_pg_pattern(base, pattern, "n.nspname", "c.relname")
    }

    fn list_sequences_query(&self, _pattern: Option<&str>, _verbose: bool) -> String {
        // Redshift uses IDENTITY columns instead of sequences.
        "SELECT 'Sequences are not supported on Amazon Redshift. Use IDENTITY columns or \\dsh for Data Shares.' AS \"Notice\";".to_string()
    }

    fn list_functions_query(&self, pattern: Option<&str>, verbose: bool) -> String {
        let base = if verbose {
            "SELECT \
                n.nspname AS \"Schema\", \
                p.proname AS \"Name\", \
                pg_catalog.format_type(p.prorettype, NULL) AS \"Result data type\", \
                pg_catalog.oidvectortypes(p.proargtypes) AS \"Argument data types\", \
                CASE p.prokind \
                    WHEN 'p' THEN 'proc' \
                    WHEN 'a' THEN 'agg' \
                    ELSE 'func' \
                END AS \"Type\", \
                pg_catalog.pg_get_userbyid(p.proowner) AS \"Owner\", \
                CASE WHEN p.prosecdef THEN 'definer' ELSE 'invoker' END AS \"Security\", \
                l.lanname AS \"Language\", \
                p.prosrc AS \"Source code\", \
                pg_catalog.obj_description(p.oid, 'pg_proc') AS \"Description\" \
             FROM pg_catalog.pg_proc_info p \
             JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
             LEFT JOIN pg_catalog.pg_language l ON l.oid = p.prolang \
             WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') \
               AND n.nspname NOT LIKE 'pg_temp_%'"
        } else {
            "SELECT \
                n.nspname AS \"Schema\", \
                p.proname AS \"Name\", \
                pg_catalog.format_type(p.prorettype, NULL) AS \"Result data type\", \
                pg_catalog.oidvectortypes(p.proargtypes) AS \"Argument data types\", \
                CASE p.prokind \
                    WHEN 'p' THEN 'proc' \
                    WHEN 'a' THEN 'agg' \
                    ELSE 'func' \
                END AS \"Type\" \
             FROM pg_catalog.pg_proc_info p \
             JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
             WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') \
               AND n.nspname NOT LIKE 'pg_temp_%'"
        };

        apply_proc_pattern(base, pattern)
    }

    fn list_types_query(&self, pattern: Option<&str>, verbose: bool) -> String {
        let base = if verbose {
            "SELECT \
                n.nspname AS \"Schema\", \
                pg_catalog.format_type(t.oid, NULL) AS \"Name\", \
                pg_catalog.pg_get_userbyid(t.typowner) AS \"Owner\", \
                pg_catalog.obj_description(t.oid, 'pg_type') AS \"Description\" \
             FROM pg_catalog.pg_type t \
             LEFT JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace \
             WHERE (t.typrelid = 0 OR (SELECT c.relkind = 'c' FROM pg_catalog.pg_class c WHERE c.oid = t.typrelid)) \
               AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_type el WHERE el.oid = t.typelem AND el.typarray = t.oid) \
               AND n.nspname NOT IN ('pg_catalog', 'information_schema') \
               AND n.nspname NOT LIKE 'pg_temp_%'"
        } else {
            "SELECT \
                n.nspname AS \"Schema\", \
                pg_catalog.format_type(t.oid, NULL) AS \"Name\", \
                pg_catalog.obj_description(t.oid, 'pg_type') AS \"Description\" \
             FROM pg_catalog.pg_type t \
             LEFT JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace \
             WHERE (t.typrelid = 0 OR (SELECT c.relkind = 'c' FROM pg_catalog.pg_class c WHERE c.oid = t.typrelid)) \
               AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_type el WHERE el.oid = t.typelem AND el.typarray = t.oid) \
               AND n.nspname NOT IN ('pg_catalog', 'information_schema') \
               AND n.nspname NOT LIKE 'pg_temp_%'"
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
                ELSE 'other' \
            END AS \"Type\", \
            pg_catalog.array_to_string(c.relacl, E'\\n') AS \"Access privileges\" \
         FROM pg_catalog.pg_class c \
         LEFT JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE c.relkind IN ('r', 'v') \
           AND n.nspname NOT IN ('pg_catalog', 'information_schema') \
           AND n.nspname NOT LIKE 'pg_temp_%'";

        apply_pg_pattern(base, pattern, "n.nspname", "c.relname")
    }

    fn list_extensions_query(&self, _pattern: Option<&str>) -> Option<String> {
        None
    }

    fn list_extension_objects_query(&self, _pattern: Option<&str>) -> Option<String> {
        None
    }

    fn show_function_query(&self, name: &str) -> String {
        let clean = escape_sql_literal(name);
        if clean.contains('.') {
            let parts: Vec<&str> = clean.splitn(2, '.').collect();
            format!(
                "SELECT p.prosrc \
                 FROM pg_catalog.pg_proc p \
                 JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
                 WHERE n.nspname ILIKE '{}' AND p.proname ILIKE '{}' \
                 LIMIT 1;",
                parts[0], parts[1]
            )
        } else {
            format!(
                "SELECT p.prosrc \
                 FROM pg_catalog.pg_proc p \
                 JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
                 WHERE p.proname ILIKE '{}' \
                   AND n.nspname NOT IN ('pg_catalog', 'information_schema') \
                 ORDER BY (n.nspname = 'public') DESC \
                 LIMIT 1;",
                clean
            )
        }
    }

    fn list_users_query(&self, pattern: Option<&str>, _verbose: bool) -> String {
        let filter = if let Some(p) = pattern {
            format!(" WHERE usename ILIKE '{}'", pattern_to_like(p))
        } else {
            String::new()
        };
        format!(
            "SELECT \
                usename AS \"Role name\", \
                CASE WHEN usesuper THEN 'yes' ELSE 'no' END AS \"Superuser\", \
                CASE WHEN usecreatedb THEN 'yes' ELSE 'no' END AS \"Create DB\", \
                valuntil AS \"Valid until\" \
             FROM pg_user{} \
             ORDER BY 1;",
            filter
        )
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

        let desc_col = if verbose {
            ", pg_catalog.col_description(a.attrelid, a.attnum) AS \"Description\""
        } else {
            ""
        };

        format!(
            "SELECT \
                a.attname AS \"Column\", \
                pg_catalog.format_type(a.atttypid, a.atttypmod) AS \"Type\", \
                CASE WHEN a.attencodingtype = 0 THEN 'none' \
                     WHEN a.attencodingtype = 1 THEN 'raw' \
                     WHEN a.attencodingtype = 2 THEN 'bytedict' \
                     WHEN a.attencodingtype = 3 THEN 'delta' \
                     WHEN a.attencodingtype = 4 THEN 'lzo' \
                     WHEN a.attencodingtype = 5 THEN 'runlength' \
                     WHEN a.attencodingtype = 6 THEN 'text255' \
                     WHEN a.attencodingtype = 7 THEN 'text32k' \
                     WHEN a.attencodingtype = 8 THEN 'zstd' \
                     WHEN a.attencodingtype = 9 THEN 'az64' \
                     ELSE 'other' \
                END AS \"Encoding\", \
                CASE WHEN a.attisdistkey THEN 'true' ELSE 'false' END AS \"DistKey\", \
                CASE WHEN a.attsortkeyord > 0 THEN a.attsortkeyord::text ELSE '' END AS \"SortKey\", \
                CASE WHEN a.attnotnull THEN 'not null' ELSE '' END AS \"Nullable\", \
                COALESCE(pg_catalog.pg_get_expr(d.adbin, d.adrelid), '') AS \"Default\"{} \
             FROM pg_catalog.pg_attribute a \
             LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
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
            desc_col, tbl, tbl, tbl, schema_filter, tbl, tbl
        )
    }

    fn describe_external_table_query(&self, schema: Option<&str>, table: &str) -> Option<String> {
        let tbl = escape_sql_literal(table);
        let q = if let Some(s) = schema {
            let sch = escape_sql_literal(s);
            format!(
                "SELECT \
                    columnname AS \"Column\", \
                    external_type AS \"Type\", \
                    CASE WHEN is_partition_key = 1 THEN 'PARTITION KEY' ELSE '' END AS \"Partition\" \
                 FROM svv_external_columns \
                 WHERE schemaname = lower('{}') AND tablename = lower('{}') \
                 ORDER BY columnnum;",
                sch, tbl
            )
        } else {
            format!(
                "SELECT \
                    schemaname AS \"Schema\", \
                    columnname AS \"Column\", \
                    external_type AS \"Type\", \
                    CASE WHEN is_partition_key = 1 THEN 'PARTITION KEY' ELSE '' END AS \"Partition\" \
                 FROM svv_external_columns \
                 WHERE tablename = lower('{}') \
                 ORDER BY schemaname, columnnum;",
                tbl
            )
        };
        Some(q)
    }

    fn describe_all_columns_query(
        &self,
        database: Option<&str>,
        schema: Option<&str>,
        table: &str,
    ) -> Option<String> {
        let tbl_esc = escape_sql_literal(table);
        let db_filter = match database {
            Some(db) => format!("database_name ILIKE '{}'", escape_sql_literal(db)),
            None => "database_name = current_database()".to_string(),
        };
        let q = match schema {
            Some(s) => {
                let sch_esc = escape_sql_literal(s);
                format!(
                    "SELECT \
                        column_name AS \"Column\", \
                        data_type AS \"Type\", \
                        CASE WHEN is_nullable = 'NO' THEN 'not null' ELSE '' END AS \"Nullable\", \
                        COALESCE(column_default, '') AS \"Default\" \
                     FROM svv_all_columns \
                     WHERE {} \
                       AND (table_name = lower('{}') OR table_name = '{}' OR table_name ILIKE '{}') \
                       AND (schema_name = lower('{}') OR schema_name = '{}' OR schema_name ILIKE '{}') \
                     ORDER BY ordinal_position;",
                    db_filter, tbl_esc, tbl_esc, tbl_esc, sch_esc, sch_esc, sch_esc
                )
            }
            None => format!(
                "SELECT \
                    schema_name AS \"Schema\", \
                    column_name AS \"Column\", \
                    data_type AS \"Type\", \
                    CASE WHEN is_nullable = 'NO' THEN 'not null' ELSE '' END AS \"Nullable\", \
                    COALESCE(column_default, '') AS \"Default\" \
                 FROM svv_all_columns \
                 WHERE {} \
                   AND (table_name = lower('{}') OR table_name = '{}' OR table_name ILIKE '{}') \
                   AND schema_name NOT IN ('pg_catalog', 'information_schema') \
                   AND schema_name NOT LIKE 'pg_temp_%' \
                 ORDER BY schema_name, ordinal_position;",
                db_filter, tbl_esc, tbl_esc, tbl_esc
            ),
        };
        Some(q)
    }

    fn list_external_tables_query(&self, pattern: Option<&str>) -> Option<String> {
        let base = "SELECT \
            schemaname AS \"Schema\", \
            tablename AS \"Table\", \
            location AS \"S3 Location\", \
            input_format AS \"Input Format\", \
            serialization_lib AS \"SerDe Lib\" \
         FROM svv_external_tables";

        let q = if let Some(p) = pattern {
            let pat = pattern_to_like(p);
            format!("{} WHERE tablename ILIKE '{}' ORDER BY 1, 2;", base, pat)
        } else {
            format!("{} ORDER BY 1, 2;", base)
        };
        Some(q)
    }

    fn list_external_partitions_query(&self, schema: Option<&str>, table: &str) -> Option<String> {
        let tbl = escape_sql_literal(table);
        let q = if let Some(s) = schema {
            let sch = escape_sql_literal(s);
            format!(
                "SELECT \
                    schemaname AS \"Schema\", \
                    tablename AS \"Table\", \
                    values AS \"Partition Values\", \
                    location AS \"Location\" \
                 FROM svv_external_partitions \
                 WHERE schemaname = '{}' AND tablename = '{}' \
                 ORDER BY 1, 2 LIMIT 100;",
                sch, tbl
            )
        } else {
            format!(
                "SELECT \
                    schemaname AS \"Schema\", \
                    tablename AS \"Table\", \
                    values AS \"Partition Values\", \
                    location AS \"Location\" \
                 FROM svv_external_partitions \
                 WHERE tablename = '{}' \
                 ORDER BY 1, 2 LIMIT 100;",
                tbl
            )
        };
        Some(q)
    }

    fn list_datashares_query(&self) -> Option<&'static str> {
        Some(
            "SELECT \
                share_name AS \"Share Name\", \
                share_owner AS \"Owner\", \
                CASE WHEN is_public THEN 'true' ELSE 'false' END AS \"Public\", \
                share_type AS \"Type\" \
             FROM svv_datashares \
             ORDER BY 1;",
        )
    }
}

pub fn fallback_redshift_functions_query(pattern: Option<&str>, verbose: bool) -> String {
    let base = if verbose {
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
         JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
         LEFT JOIN pg_catalog.pg_language l ON l.oid = p.prolang \
         WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') \
           AND n.nspname NOT LIKE 'pg_temp_%'"
    } else {
        "SELECT \
            n.nspname AS \"Schema\", \
            p.proname AS \"Name\", \
            pg_catalog.format_type(p.prorettype, NULL) AS \"Result data type\", \
            pg_catalog.oidvectortypes(p.proargtypes) AS \"Argument data types\", \
            CASE WHEN p.proisagg THEN 'agg' ELSE 'func' END AS \"Type\" \
         FROM pg_catalog.pg_proc p \
         JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
         WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') \
           AND n.nspname NOT LIKE 'pg_temp_%'"
    };

    apply_proc_pattern(base, pattern)
}

fn build_svv_tables_query(type_filter: &str, pattern: Option<&str>, verbose: bool) -> String {
    let base = if verbose {
        "SELECT \
            t.schema_name AS \"Schema\", \
            t.table_name AS \"Name\", \
            t.table_type AS \"Type\", \
            pg_catalog.pg_get_userbyid(c.relowner) AS \"Owner\", \
            pg_catalog.obj_description(c.oid, 'pg_class') AS \"Description\" \
         FROM svv_all_tables t \
         LEFT JOIN pg_catalog.pg_namespace n \
           ON t.database_name = current_database() AND n.nspname = t.schema_name \
         LEFT JOIN pg_catalog.pg_class c ON c.relnamespace = n.oid AND c.relname = t.table_name"
    } else {
        "SELECT \
            t.schema_name AS \"Schema\", \
            t.table_name AS \"Name\", \
            t.table_type AS \"Type\" \
         FROM svv_all_tables t"
    };

    if let Some(p) = pattern {
        let pat = pattern_to_like(p);
        let parts: Vec<&str> = pat.split('.').collect();
        if parts.len() >= 3 {
            let parts3: Vec<&str> = pat.splitn(3, '.').collect();
            format!(
                "{} WHERE t.database_name ILIKE '{}' AND t.schema_name ILIKE '{}' AND t.table_name ILIKE '{}' AND t.schema_name NOT LIKE 'pg_temp_%' AND {} ORDER BY 1, 2;",
                base, parts3[0], parts3[1], parts3[2], type_filter
            )
        } else if pat == "%" || pat == "%.%" {
            format!(
                "{} WHERE t.database_name = current_database() AND t.schema_name NOT LIKE 'pg_temp_%' AND {} ORDER BY 1, 2;",
                base, type_filter
            )
        } else if parts.len() == 2 {
            format!(
                "{} WHERE t.database_name = current_database() AND t.schema_name ILIKE '{}' AND t.table_name ILIKE '{}' AND {} ORDER BY 1, 2;",
                base, parts[0], parts[1], type_filter
            )
        } else {
            format!(
                "{} WHERE t.database_name = current_database() \
                   AND t.schema_name NOT IN ('pg_catalog', 'information_schema', 'pg_internal') \
                   AND t.schema_name NOT LIKE 'pg_temp_%' \
                   AND {} \
                   AND t.table_name ILIKE '{}' \
                 ORDER BY 1, 2;",
                base, type_filter, pat
            )
        }
    } else {
        format!(
            "{} WHERE t.database_name = current_database() \
               AND t.schema_name NOT IN ('pg_catalog', 'information_schema', 'pg_internal') \
               AND t.schema_name NOT LIKE 'pg_temp_%' \
               AND {} \
             ORDER BY 1, 2;",
            base, type_filter
        )
    }
}

fn apply_proc_pattern(base: &str, pattern: Option<&str>) -> String {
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

fn apply_pg_pattern(base: &str, pattern: Option<&str>, schema_col: &str, name_col: &str) -> String {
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
