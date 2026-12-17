use rustsql::dialect::postgres::PostgresDialect;
use rustsql::dialect::redshift::RedshiftDialect;
use rustsql::dialect::Dialect;

#[test]
fn test_redshift_dialect_queries() {
    let dialect = RedshiftDialect;
    assert!(dialect.has_external_support());

    // Databases query uses svv_redshift_databases and supports verbose + pattern
    let db_sql = dialect.list_databases_query(None, false);
    assert!(db_sql.contains("svv_redshift_databases"));
    let db_v_sql = dialect.list_databases_query(Some("analytics*"), true);
    assert!(db_v_sql.contains("shobj_description"));
    assert!(db_v_sql.contains("ILIKE 'analytics%'"));

    // Schemas query uses svv_all_schemas scoped to current_database() by default
    let schema_sql = dialect.list_schemas_query(None, false);
    assert!(schema_sql.contains("svv_all_schemas"));
    assert!(schema_sql.contains("schema_type"));
    assert!(schema_sql.contains("s.database_name = current_database()"));
    let schema_v_sql = dialect.list_schemas_query(Some("spectrum*"), true);
    assert!(schema_v_sql.contains("s.database_name = current_database()"));
    assert!(schema_v_sql.contains("ILIKE 'spectrum%'"));
    assert!(schema_v_sql.contains("Access privileges"));
    assert!(schema_v_sql.contains("Description"));
    let ext_db_schema_sql = dialect.list_schemas_query(Some("xxx.*"), false);
    assert!(ext_db_schema_sql.contains("s.database_name ILIKE 'xxx'"));
    assert!(ext_db_schema_sql.contains("s.schema_name ILIKE '%'"));
    assert!(!ext_db_schema_sql.contains("s.database_name = current_database()"));

    // Tables & Relations queries use svv_all_tables scoped to current_database() by default
    let rel_sql = dialect.list_relations_query(None, false);
    assert!(rel_sql.contains("svv_all_tables"));
    assert!(rel_sql.contains("t.database_name = current_database()"));
    assert!(rel_sql.contains("VIEW"));
    let tbl_sql = dialect.list_tables_query(None, false);
    assert!(tbl_sql.contains("svv_all_tables"));
    assert!(tbl_sql.contains("t.database_name = current_database()"));
    assert!(tbl_sql.contains("EXTERNAL TABLE"));
    let tbl_v_sql = dialect.list_tables_query(Some("pub?.users*"), true);
    assert!(tbl_v_sql.contains("t.database_name = current_database()"));
    assert!(tbl_v_sql.contains("obj_description"));
    assert!(tbl_v_sql.contains("ILIKE 'pub_'"));
    assert!(tbl_v_sql.contains("ILIKE 'users%'"));
    let ext_db_tbl_sql = dialect.list_tables_query(Some("xxx.sales.*"), false);
    assert!(ext_db_tbl_sql.contains("t.database_name ILIKE 'xxx'"));
    assert!(ext_db_tbl_sql.contains("t.schema_name ILIKE 'sales'"));
    assert!(ext_db_tbl_sql.contains("t.table_name ILIKE '%'"));
    assert!(!ext_db_tbl_sql.contains("t.database_name = current_database()"));

    // svv_all_columns helper scopes to current_database() unless explicit db is provided
    let local_cols_sql = dialect
        .describe_all_columns_query(None, Some("public"), "users")
        .unwrap();
    assert!(local_cols_sql.contains("database_name = current_database()"));
    let cross_cols_sql = dialect
        .describe_all_columns_query(Some("xxx"), Some("sales"), "orders")
        .unwrap();
    assert!(cross_cols_sql.contains("database_name ILIKE 'xxx'"));
    assert!(cross_cols_sql.contains("schema_name ILIKE 'sales'"));
    assert!(cross_cols_sql.contains("table_name ILIKE 'orders'"));

    // Functions query uses pg_proc_info
    let fn_sql = dialect.list_functions_query(None, false);
    assert!(fn_sql.contains("pg_proc_info"));
    assert!(fn_sql.contains("proargtypes"));

    // Functions verbose query includes source code, owner & description
    let fn_verbose_sql = dialect.list_functions_query(Some("maindata.p_*"), true);
    assert!(fn_verbose_sql.contains("Source code"));
    assert!(fn_verbose_sql.contains("Owner"));
    assert!(fn_verbose_sql.contains("Description"));
    assert!(fn_verbose_sql.contains("ILIKE 'maindata'"));
    assert!(fn_verbose_sql.contains("ILIKE 'p_%'"));

    // Redshift fallback functions query uses pg_proc
    let fb_sql = rustsql::dialect::redshift::fallback_redshift_functions_query(None, true);
    assert!(fb_sql.contains("pg_catalog.pg_proc"));
    assert!(fb_sql.contains("Description"));

    // Show function query
    let sf_sql = dialect.show_function_query("maindata.my_proc");
    assert!(sf_sql.contains("SELECT p.prosrc"));
    assert!(sf_sql.contains("ILIKE 'maindata'"));
    assert!(sf_sql.contains("ILIKE 'my_proc'"));

    // Materialized views query
    let mv_sql = dialect.list_materialized_views_query(None, true);
    assert!(mv_sql.contains("MATERIALIZED VIEW"));
    assert!(mv_sql.contains("Description"));

    // Indexes query
    let idx_sql = dialect.list_indexes_query(None, false);
    assert!(idx_sql.contains("c.relkind = 'i'"));
    let idx_v_sql = dialect.list_indexes_query(None, true);
    assert!(idx_v_sql.contains("pg_get_indexdef"));
    assert!(idx_v_sql.contains("Description"));

    // Types query
    let type_sql = dialect.list_types_query(None, false);
    assert!(type_sql.contains("pg_catalog.pg_type"));

    // External tables query uses svv_external_tables
    let ext_tbl_sql = dialect.list_external_tables_query(None).unwrap();
    assert!(ext_tbl_sql.contains("svv_external_tables"));
    assert!(ext_tbl_sql.contains("input_format"));

    // External columns describe
    let ext_desc = dialect.describe_external_table_query(Some("ext_schema"), "events").unwrap();
    assert!(ext_desc.contains("svv_external_columns"));
    assert!(ext_desc.contains("is_partition_key"));

    // External partitions query
    let part_sql = dialect.list_external_partitions_query(Some("ext_schema"), "events").unwrap();
    assert!(part_sql.contains("svv_external_partitions"));

    // Local table describe uses pg_attribute with Redshift distkey, sortkey, encoding & verbose Description
    let local_desc = dialect.describe_table_query(Some("public"), "users", false);
    assert!(local_desc.contains("pg_attribute"));
    assert!(local_desc.contains("DistKey"));
    assert!(local_desc.contains("SortKey"));
    assert!(local_desc.contains("Encoding"));
    assert!(!local_desc.contains("col_description"));

    let local_desc_v = dialect.describe_table_query(Some("public"), "users", true);
    assert!(local_desc_v.contains("pg_catalog.col_description"));
    assert!(local_desc_v.contains("AS \"Description\""));

    // Data shares query
    let ds_sql = dialect.list_datashares_query().unwrap();
    assert!(ds_sql.contains("svv_datashares"));
}

#[test]
fn test_postgres_dialects_queries() {
    let modern = PostgresDialect::new(140000, true);
    let legacy = PostgresDialect::new(90600, false);

    assert!(!modern.has_external_support());
    assert!(!legacy.has_external_support());

    // \l and \l+
    let db_sql = modern.list_databases_query(None, false);
    assert!(db_sql.contains("Access privileges"));
    let db_v_sql = modern.list_databases_query(Some("prod*"), true);
    assert!(db_v_sql.contains("pg_database_size"));
    assert!(db_v_sql.contains("Tablespace"));
    assert!(db_v_sql.contains("shobj_description"));
    assert!(db_v_sql.contains("ILIKE 'prod%'"));

    // \dn and \dn+
    let dn_v_sql = modern.list_schemas_query(None, true);
    assert!(dn_v_sql.contains("Access privileges"));
    assert!(dn_v_sql.contains("obj_description"));

    // \d relation listing includes tables, views, matviews, sequences
    let rel_sql = modern.list_relations_query(None, false);
    assert!(rel_sql.contains("'r', 'p', 'v', 'm', 'S', 'f'"));
    let rel_v_sql = modern.list_relations_query(Some("u?ers*"), true);
    assert!(rel_v_sql.contains("Persistence"));
    assert!(rel_v_sql.contains("Access method"));
    assert!(rel_v_sql.contains("Size"));
    assert!(rel_v_sql.contains("Description"));
    assert!(rel_v_sql.contains("ILIKE 'u_ers%'"));

    // Modern PG includes partitioned tables 'p' and verbose columns on \dt+
    let mod_tbl = modern.list_tables_query(None, false);
    assert!(mod_tbl.contains("'p' THEN 'partitioned table'"));
    let mod_tbl_v = modern.list_tables_query(None, true);
    assert!(mod_tbl_v.contains("Persistence"));
    assert!(mod_tbl_v.contains("Access method"));
    assert!(mod_tbl_v.contains("Size"));
    assert!(mod_tbl_v.contains("Description"));

    // Legacy PG excludes partitioned tables from relkind
    let leg_tbl = legacy.list_tables_query(None, false);
    assert!(!leg_tbl.contains("'p' THEN 'partitioned table'"));
    assert!(leg_tbl.contains("c.relkind IN ('r', 'f')"));

    // \dv+ and \ds+
    let dv_v = modern.list_views_query(None, true);
    assert!(dv_v.contains("Persistence"));
    assert!(dv_v.contains("Description"));
    let ds_v = modern.list_sequences_query(None, true);
    assert!(ds_v.contains("Persistence"));
    assert!(ds_v.contains("Size"));
    assert!(ds_v.contains("Description"));

    // \d and \d+ describe table
    let desc_sql = modern.describe_table_query(Some("public"), "users", false);
    assert!(desc_sql.contains("Collation"));
    assert!(desc_sql.contains("attidentity"));
    assert!(!desc_sql.contains("col_description"));

    let desc_v_sql = modern.describe_table_query(Some("public"), "users", true);
    assert!(desc_v_sql.contains("Storage"));
    assert!(desc_v_sql.contains("Compression"));
    assert!(desc_v_sql.contains("Stats target"));
    assert!(desc_v_sql.contains("pg_catalog.col_description"));
    assert!(desc_v_sql.contains("AS \"Description\""));

    let leg_desc_v = legacy.describe_table_query(None, "users", true);
    assert!(!leg_desc_v.contains("Compression"));
    assert!(leg_desc_v.contains("Storage"));
    assert!(leg_desc_v.contains("pg_catalog.col_description"));

    // Modern PG functions query uses pg_get_function_result and prokind
    let mod_fn = modern.list_functions_query(None, false);
    assert!(mod_fn.contains("pg_catalog.pg_get_function_result"));
    assert!(mod_fn.contains("p.prokind"));

    // Modern PG functions verbose query includes description, parallel & volatility
    let mod_fn_v = modern.list_functions_query(Some("users*"), true);
    assert!(mod_fn_v.contains("Volatility"));
    assert!(mod_fn_v.contains("Parallel"));
    assert!(mod_fn_v.contains("Description"));
    assert!(mod_fn_v.contains("ILIKE 'users%'"));

    // Legacy PG functions query uses oidvectortypes and verbose includes Description
    let leg_fn = legacy.list_functions_query(None, false);
    assert!(leg_fn.contains("oidvectortypes"));
    assert!(leg_fn.contains("proisagg"));
    let leg_fn_v = legacy.list_functions_query(None, true);
    assert!(leg_fn_v.contains("Description"));

    // Materialized views query
    let mv_sql = modern.list_materialized_views_query(None, true);
    assert!(mv_sql.contains("c.relkind IN ('m')"));
    assert!(mv_sql.contains("Access method"));
    assert!(mv_sql.contains("Description"));

    // Indexes query
    let idx_sql = modern.list_indexes_query(None, true);
    assert!(idx_sql.contains("c.relkind = 'i'"));
    assert!(idx_sql.contains("c.relkind = 'I'"));
    assert!(idx_sql.contains("pg_catalog.pg_get_indexdef"));
    assert!(idx_sql.contains("Persistence"));
    assert!(idx_sql.contains("Description"));

    // Sequences query
    let seq_sql = modern.list_sequences_query(None, false);
    assert!(seq_sql.contains("c.relkind IN ('S')"));

    // Types query
    let type_sql = modern.list_types_query(None, true);
    assert!(type_sql.contains("pg_catalog.pg_type"));
    assert!(type_sql.contains("typowner"));
    assert!(type_sql.contains("Internal name"));
    assert!(type_sql.contains("Elements"));

    // Privileges query
    let priv_sql = modern.list_privileges_query(None);
    assert!(priv_sql.contains("relacl"));

    // Extensions query & \dx+ objects query
    let ext_sql = modern.list_extensions_query(Some("pg_*")).unwrap();
    assert!(ext_sql.contains("pg_catalog.pg_extension"));
    assert!(ext_sql.contains("ILIKE 'pg_%'"));
    let ext_obj_sql = modern.list_extension_objects_query(Some("pg_*")).unwrap();
    assert!(ext_obj_sql.contains("pg_describe_object"));
    assert!(ext_obj_sql.contains("ILIKE 'pg_%'"));

    // Show function query uses pg_get_functiondef on modern PG, prosrc on very old PG
    let sf_sql = modern.show_function_query("my_func");
    assert!(sf_sql.contains("pg_catalog.pg_get_functiondef(p.oid)"));
    assert!(sf_sql.contains("ILIKE 'my_func'"));

    let ancient = PostgresDialect::new(80000, false);
    let ancient_sf = ancient.show_function_query("my_func");
    assert!(ancient_sf.contains("SELECT p.prosrc"));

    // Roles query: verify NOT r.rolcanlogin fix, array_to_string, Member of & Description
    let mod_users = modern.list_users_query(None, false);
    assert!(mod_users.contains("pg_catalog.pg_roles"));
    assert!(mod_users.contains("NOT r.rolcanlogin THEN 'Cannot login'"));
    assert!(mod_users.contains("array_to_string"));
    assert!(mod_users.contains("Member of"));
    assert!(!mod_users.contains("shobj_description"));

    let mod_users_v = modern.list_users_query(Some("app_*"), true);
    assert!(mod_users_v.contains("shobj_description(r.oid, 'pg_authid')"));
    assert!(mod_users_v.contains("ILIKE 'app_%'"));

    let leg_users = legacy.list_users_query(None, false);
    assert!(leg_users.contains("pg_catalog.pg_roles"));

    let ancient_users = ancient.list_users_query(None, false);
    assert!(ancient_users.contains("pg_user"));
}
