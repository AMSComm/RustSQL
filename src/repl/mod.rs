pub mod completer;
pub mod highlighter;
pub mod prompt;

use crate::connection::{DbConnection, NoticeSuppressionGuard};
use crate::dialect::Dialect;
use crate::error::Result;
use crate::meta::{execute_meta_command, parse_meta_command, AppState};
use colored::Colorize;
use completer::{is_cross_db_blocked, LoadRequest, SchemaLoader, SqlCompleter};
use highlighter::SqlHighlighter;
use prompt::PromptBuilder;
use rustyline::completion::{Completer, Pair};
use rustyline::error::ReadlineError;
use rustyline::highlight::{CmdKind, Highlighter};
use rustyline::hint::Hinter;
use rustyline::validate::Validator;
use rustyline::{
    Cmd, CompletionType, Config, Context, EditMode, Editor, Helper, KeyCode, KeyEvent, Modifiers,
    Movement,
};
use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

#[derive(Clone)]
pub struct RsqlHelper {
    pub completer: SqlCompleter,
    pub highlighter: SqlHighlighter,
}

impl Helper for RsqlHelper {}

impl Completer for RsqlHelper {
    type Candidate = Pair;

    fn complete(
        &self,
        line: &str,
        pos: usize,
        ctx: &Context<'_>,
    ) -> rustyline::Result<(usize, Vec<Pair>)> {
        self.completer.complete(line, pos, ctx)
    }
}

impl Highlighter for RsqlHelper {
    fn highlight<'l>(&self, line: &'l str, pos: usize) -> Cow<'l, str> {
        self.completer.prefetch_for_input(line);
        self.highlighter.highlight(line, pos)
    }

    fn highlight_char(&self, line: &str, pos: usize, forced: CmdKind) -> bool {
        self.highlighter.highlight_char(line, pos, forced)
    }
}

impl Validator for RsqlHelper {}

impl Hinter for RsqlHelper {
    type Hint = String;
}

/// Configures psql-style history navigation and multiline cursor movement.
fn configure_keybindings(rl: &mut Editor<RsqlHelper, rustyline::history::DefaultHistory>) {
    // Match psql: Up/Down always navigate history even in multiline buffers.
    rl.bind_sequence(KeyEvent(KeyCode::Up, Modifiers::NONE), Cmd::PreviousHistory);
    rl.bind_sequence(KeyEvent(KeyCode::Down, Modifiers::NONE), Cmd::NextHistory);

    // Move cursor up/down within multiline queries using Alt+Up/Down or Ctrl+Up/Down.
    rl.bind_sequence(
        KeyEvent(KeyCode::Up, Modifiers::ALT),
        Cmd::Move(Movement::LineUp(1)),
    );
    rl.bind_sequence(
        KeyEvent(KeyCode::Down, Modifiers::ALT),
        Cmd::Move(Movement::LineDown(1)),
    );
    rl.bind_sequence(
        KeyEvent(KeyCode::Up, Modifiers::CTRL),
        Cmd::Move(Movement::LineUp(1)),
    );
    rl.bind_sequence(
        KeyEvent(KeyCode::Down, Modifiers::CTRL),
        Cmd::Move(Movement::LineDown(1)),
    );
}

#[derive(Debug, PartialEq, Eq)]
enum ReplLineAction {
    Ignore,
    MetaOrHelp,
    IncompleteQuery,
    CompleteQuery(String),
}

/// Accumulates a readline line into `query_buffer` (preserving newlines) and returns
/// the resulting REPL action without recording incomplete SQL lines prematurely.
fn process_repl_line(query_buffer: &mut String, line: &str) -> ReplLineAction {
    let trimmed = line.trim();

    if query_buffer.is_empty() {
        if trimmed.is_empty() {
            return ReplLineAction::Ignore;
        }
        if trimmed.starts_with('\\') || trimmed.eq_ignore_ascii_case("help") {
            return ReplLineAction::MetaOrHelp;
        }
        query_buffer.push_str(line.trim_end());
    } else {
        query_buffer.push('\n');
        query_buffer.push_str(line.trim_end());
    }

    if query_buffer.trim_end().ends_with(';') {
        let full_query = query_buffer.trim().to_string();
        query_buffer.clear();
        ReplLineAction::CompleteQuery(full_query)
    } else {
        ReplLineAction::IncompleteQuery
    }
}

pub async fn run_interactive_repl(
    mut conn: DbConnection,
    mut state: AppState,
) -> Result<()> {
    let history_path = dirs::home_dir().map(|h| h.join(".ruql_history"));

    let (schema_tx, mut schema_rx) = tokio::sync::mpsc::unbounded_channel::<LoadRequest>();
    let schema_notify = Arc::new((Mutex::new(()), Condvar::new()));
    let completer = SqlCompleter::with_loader(SchemaLoader {
        tx: schema_tx,
        notify: Arc::clone(&schema_notify),
    });

    let (conn_watch_tx, conn_watch_rx) = tokio::sync::watch::channel((
        Arc::clone(&conn.client),
        Arc::clone(&conn.dialect),
        Arc::clone(&conn.suppress_notices),
    ));

    let is_query_running = Arc::new(AtomicBool::new(false));
    let keepalive_enabled = Arc::new(AtomicBool::new(conn.config.keepalives));
    let mut session_tracker = SessionTracker::default();

    // Application-level keepalive heartbeat (enabled by default; disable via --no-keepalive,
    // PGKEEPALIVES=0, ?keepalives=0, or PGKEEPALIVE_QUERY_INTERVAL=0).
    let hb_interval_secs = std::env::var("PGKEEPALIVE_QUERY_INTERVAL")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(45);
    if hb_interval_secs > 0 {
        let hb_watch_rx = conn_watch_rx.clone();
        let hb_running = Arc::clone(&is_query_running);
        let hb_enabled = Arc::clone(&keepalive_enabled);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(hb_interval_secs));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            interval.tick().await; // skip immediate first tick
            loop {
                interval.tick().await;
                if hb_running.load(Ordering::Relaxed) || !hb_enabled.load(Ordering::Relaxed) {
                    continue;
                }
                let client = {
                    let guard = hb_watch_rx.borrow();
                    Arc::clone(&guard.0)
                };
                if !client.is_closed() {
                    let _ = client.simple_query("").await;
                }
            }
        });
    }

    // Background lazy loader for non-default schemas, external databases, and table columns
    let bg_completer = completer.clone();
    let bg_notify = Arc::clone(&schema_notify);
    tokio::spawn(async move {
        while let Some(req) = schema_rx.recv().await {
            let (client, dialect, suppress_notices) = {
                let guard = conn_watch_rx.borrow();
                (
                    Arc::clone(&guard.0),
                    Arc::clone(&guard.1),
                    Arc::clone(&guard.2),
                )
            };

            match req {
                LoadRequest::Database(db) => {
                    let db_lower = db.trim().to_lowercase();
                    let skip = bg_completer
                        .cache
                        .read()
                        .map(|c| {
                            c.catalog_access_denied
                                || c.loaded_databases.contains(&db_lower)
                                || is_cross_db_blocked(&c, &db)
                        })
                        .unwrap_or(true);
                    if !skip && !client.is_closed() {
                        let _notice_guard = NoticeSuppressionGuard::new(&suppress_notices);
                        match fetch_database_schemas(&client, &*dialect, &db).await {
                            Ok(schemas) => bg_completer.merge_database_schemas(&db, schemas),
                            Err(true) => bg_completer.mark_database_denied(&db),
                            Err(false) => bg_completer.mark_database_loaded(&db),
                        }
                    }
                }
                LoadRequest::Schema(schema) => {
                    let schema_lower = schema.trim().to_lowercase();
                    let skip = bg_completer
                        .cache
                        .read()
                        .map(|c| {
                            c.catalog_access_denied
                                || c.loaded_schemas.contains(&schema_lower)
                                || is_cross_db_blocked(&c, &schema)
                        })
                        .unwrap_or(true);
                    if !skip && !client.is_closed() {
                        let _notice_guard = NoticeSuppressionGuard::new(&suppress_notices);
                        match fetch_schema_objects(&client, &*dialect, &schema, false).await {
                            Ok((tables, views, functions)) => {
                                bg_completer.merge_schema_objects(&schema, tables, views, functions);
                            }
                            Err(true) => {
                                if schema.contains('.') {
                                    bg_completer.mark_schema_denied(&schema);
                                } else {
                                    bg_completer.mark_catalog_access_denied();
                                }
                            }
                            Err(false) => bg_completer.mark_schema_loaded(&schema),
                        }
                    }
                }
                LoadRequest::Table(table) => {
                    let table_lower = table.trim().to_lowercase();
                    let skip = bg_completer
                        .cache
                        .read()
                        .map(|c| {
                            c.catalog_access_denied
                                || c.loaded_tables.contains(&table_lower)
                                || is_cross_db_blocked(&c, &table)
                        })
                        .unwrap_or(true);
                    if !skip && !client.is_closed() {
                        let _notice_guard = NoticeSuppressionGuard::new(&suppress_notices);
                        match fetch_table_columns(&client, &*dialect, &table).await {
                            Ok(cols) => bg_completer.set_table_columns(&table, cols),
                            Err(true) => {
                                if table.split('.').count() >= 3 {
                                    bg_completer.mark_table_loaded(&table);
                                } else {
                                    bg_completer.mark_catalog_access_denied();
                                }
                            }
                            Err(false) => bg_completer.mark_table_loaded(&table),
                        }
                    }
                }
            }
            bg_notify.1.notify_all();
        }
    });

    let helper = RsqlHelper {
        completer: completer.clone(),
        highlighter: SqlHighlighter,
    };

    let config = Config::builder()
        .completion_type(CompletionType::List)
        .completion_prompt_limit(100)
        .edit_mode(EditMode::Emacs)
        .auto_add_history(false)
        .build();

    let mut rl = Editor::with_config(config)
        .map_err(|e| crate::error::RsqlError::Other(e.to_string()))?;
    rl.set_helper(Some(helper));
    configure_keybindings(&mut rl);

    if let Some(ref path) = history_path {
        if path.exists() {
            let _ = rl.load_history(path);
        } else if let Some(home) = dirs::home_dir() {
            let rsql_hist = home.join(".rsql_history");
            let psql_hist = home.join(".psql_history");
            if rsql_hist.exists() {
                let _ = rl.load_history(&rsql_hist);
            } else if psql_hist.exists() {
                let _ = rl.load_history(&psql_hist);
            }
        }
    }

    // Print welcome banner (matching psql 17.4 compatibility)
    let client_version = "17.4";
    let server_ver = crate::connection::parse_server_short_version(
        &conn.server_version,
        conn.dialect.has_external_support(),
    );
    if server_ver == client_version {
        println!("psql ({})", client_version);
    } else {
        println!("psql ({}, server {})", client_version, server_ver);
    }
    println!("Type \"help\" for help.");
    println!();

    // Check for updates non-blockingly in background
    tokio::spawn(async move {
        if let Ok(Some(release)) = crate::updater::check_latest_release().await {
            let cur = env!("CARGO_PKG_VERSION");
            if crate::updater::is_newer_version(&release.tag_name, cur) {
                eprintln!(
                    "{} A new version of ruql is available: {} (current: v{}). Run \"ruql --update\" to update.\n",
                    "[UPDATE]".yellow().bold(),
                    release.tag_name.green().bold(),
                    cur
                );
            }
        }
    });

    // Preload auto-complete cache
    preload_cache(&conn, &completer).await;

    let mut query_buffer = String::new();

    loop {
        let prompt_builder = PromptBuilder::new(conn.config.dbname.clone(), conn.is_superuser);
        let prompt_str = if query_buffer.is_empty() {
            prompt_builder.primary_prompt()
        } else {
            prompt_builder.continuation_prompt()
        };

        match rl.readline(&prompt_str) {
            Ok(line) => {
                let trimmed = line.trim();

                match process_repl_line(&mut query_buffer, &line) {
                    ReplLineAction::Ignore => continue,
                    ReplLineAction::MetaOrHelp => {
                        let _ = rl.add_history_entry(trimmed);

                        if trimmed.starts_with('\\') {
                            if let Some(meta) = parse_meta_command(trimmed) {
                                let is_connect =
                                    matches!(meta, crate::meta::MetaCommand::Connect(..));
                                match execute_meta_command(meta, &mut conn, &mut state).await {
                                    Ok(true) => {
                                        if is_connect {
                                            session_tracker.on_reconnect();
                                            keepalive_enabled
                                                .store(conn.config.keepalives, Ordering::Relaxed);
                                            let _ = conn_watch_tx.send((
                                                Arc::clone(&conn.client),
                                                Arc::clone(&conn.dialect),
                                                Arc::clone(&conn.suppress_notices),
                                            ));
                                            preload_cache(&conn, &completer).await;
                                        }
                                        continue;
                                    }
                                    Ok(false) => break, // Quit
                                    Err(e) => {
                                        eprintln!("{}", format!("{}", e).red());
                                        continue;
                                    }
                                }
                            } else {
                                eprintln!("Invalid command \\{}. Try \\? for help.", &trimmed[1..]);
                                continue;
                            }
                        }

                        // "help" -> \?
                        let _ = execute_meta_command(
                            crate::meta::MetaCommand::HelpGeneral,
                            &mut conn,
                            &mut state,
                        )
                        .await;
                    }
                    ReplLineAction::IncompleteQuery => {
                        completer.set_query_prefix(&query_buffer);
                    }
                    ReplLineAction::CompleteQuery(full_query) => {
                        let _ = rl.add_history_entry(full_query.as_str());
                        completer.set_query_prefix("");
                        state.last_query = full_query.clone();

                        is_query_running.store(true, Ordering::Relaxed);
                        let outcome = execute_query_with_session(
                            &mut conn,
                            &full_query,
                            &state,
                            session_tracker.needs_keepalive(),
                        )
                        .await;
                        is_query_running.store(false, Ordering::Relaxed);

                        if outcome.reconnected {
                            session_tracker.on_reconnect();
                        }
                        if outcome.succeeded {
                            session_tracker.on_query(&full_query);
                        }

                        let _ = conn_watch_tx.send((
                            Arc::clone(&conn.client),
                            Arc::clone(&conn.dialect),
                            Arc::clone(&conn.suppress_notices),
                        ));
                    }
                }
            }
            Err(ReadlineError::Interrupted) => {
                // Ctrl+C: Cancel current multi-line input
                if !query_buffer.is_empty() {
                    query_buffer.clear();
                    completer.set_query_prefix("");
                    println!("{}", "^C (query buffer cleared)".yellow());
                } else {
                    println!("{}", "^C".yellow());
                }
            }
            Err(ReadlineError::Eof) => {
                // Ctrl+D: Exit
                println!("\\q");
                break;
            }
            Err(err) => {
                eprintln!("Readline error: {:?}", err);
                break;
            }
        }
    }

    if let Some(ref path) = history_path {
        let _ = rl.save_history(path);
    }

    Ok(())
}

#[derive(Default, Debug, Clone)]
pub struct SessionTracker {
    pub has_temp_table: bool,
    pub in_transaction: bool,
}

impl SessionTracker {
    pub fn needs_keepalive(&self) -> bool {
        self.has_temp_table || self.in_transaction
    }

    pub fn on_reconnect(&mut self) {
        self.has_temp_table = false;
        self.in_transaction = false;
    }

    pub fn on_query(&mut self, query: &str) {
        let upper = query.to_uppercase();
        if upper.contains("CREATE TEMP ")
            || upper.contains("CREATE TEMPORARY ")
            || upper.contains("INTO TEMP ")
            || upper.contains("INTO TEMPORARY ")
        {
            self.has_temp_table = true;
        }

        // Check transaction boundaries across statements in the batch
        for stmt in upper.split(';') {
            let trimmed = strip_leading_comments(stmt).trim_start();
            if trimmed.starts_with("BEGIN") || trimmed.starts_with("START TRANSACTION") {
                self.in_transaction = true;
            } else if trimmed.starts_with("COMMIT")
                || trimmed.starts_with("ROLLBACK")
                || trimmed.starts_with("END")
            {
                self.in_transaction = false;
            }
        }
    }
}

fn strip_leading_comments(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix("--") {
            match rest.find('\n') {
                Some(idx) => s = &rest[idx + 1..],
                None => return "",
            }
        } else if let Some(rest) = s.strip_prefix("/*") {
            match rest.find("*/") {
                Some(idx) => s = &rest[idx + 2..],
                None => return "",
            }
        } else {
            return s;
        }
    }
}

pub fn is_read_only_query(query: &str) -> bool {
    let cleaned = strip_leading_comments(query).trim_start();
    let first_word = cleaned
        .split(|c: char| c.is_whitespace() || c == '(' || c == ';')
        .next()
        .unwrap_or("")
        .to_uppercase();

    match first_word.as_str() {
        "SELECT" | "SHOW" | "VALUES" => true,
        "WITH" => {
            let upper = cleaned.to_uppercase();
            !upper.contains("INSERT ") && !upper.contains("UPDATE ") && !upper.contains("DELETE ")
        }
        "EXPLAIN" => {
            let upper = cleaned.to_uppercase();
            !upper.contains("INSERT ") && !upper.contains("UPDATE ") && !upper.contains("DELETE ")
        }
        _ => false,
    }
}

pub fn is_transport_disconnect_error(err_msg: &str) -> bool {
    let lower = err_msg.to_lowercase();
    // Never treat server-side query kills / statement timeouts as transport disconnects
    if lower.contains("canceling statement")
        || lower.contains("57014")
        || lower.contains("statement timeout")
        || lower.contains("administrator command")
        || lower.contains("out of memory")
    {
        return false;
    }
    lower.contains("connection closed")
        || lower.contains("broken pipe")
        || lower.contains("connection reset")
        || lower.contains("unexpected eof")
        || lower.contains("closed")
}

/// Format an error for REPL display without duplicating an existing `ERROR:` prefix.
fn format_repl_error(err: &impl std::fmt::Display) -> String {
    let msg = err.to_string();
    if msg.starts_with("ERROR:") {
        msg
    } else {
        format!("ERROR: {}", msg)
    }
}

struct QueryOutcome {
    succeeded: bool,
    reconnected: bool,
}

pub async fn execute_query_with_cancel(
    conn: &mut DbConnection,
    query: &str,
    state: &AppState,
) {
    let _ = execute_query_with_session(conn, query, state, false).await;
}

async fn run_cancellable_query(
    conn: &DbConnection,
    query: &str,
    state: &AppState,
) -> Option<std::result::Result<(), crate::error::RsqlError>> {
    let cancel_token = conn.client.cancel_token();
    let is_ssl = conn.is_ssl;
    let ssl_mode = conn.config.ssl_mode;
    let mut cancel_sent = false;

    let mut query_fut = std::pin::pin!(crate::output::execute_and_display_query(
        &conn.client,
        query,
        state,
        true
    ));
    let mut res = None;

    while res.is_none() {
        tokio::select! {
            r = &mut query_fut => {
                res = Some(r);
            }
            _ = tokio::signal::ctrl_c(), if !cancel_sent => {
                cancel_sent = true;
                eprintln!("{}", "Cancel request sent".yellow());
                let cancel_token_clone = cancel_token.clone();
                tokio::spawn(async move {
                    if is_ssl {
                        if let Ok(connector) = crate::connection::create_tls_connector(ssl_mode) {
                            let _ = cancel_token_clone.cancel_query(connector).await;
                        } else {
                            let _ = cancel_token_clone.cancel_query(tokio_postgres::NoTls).await;
                        }
                    } else {
                        let _ = cancel_token_clone.cancel_query(tokio_postgres::NoTls).await;
                    }
                });
            }
            _ = tokio::signal::ctrl_c(), if cancel_sent => {
                eprintln!("{}", "^C (forced abort)".red());
                break;
            }
        }
    }
    res
}

async fn execute_query_with_session(
    conn: &mut DbConnection,
    query: &str,
    state: &AppState,
    had_ephemeral_state: bool,
) -> QueryOutcome {
    let mut reconnected = false;

    if conn.is_closed() {
        eprintln!("{}", "The connection to the server was lost. Attempting reset: ...".yellow());
        match conn.reconnect().await {
            Ok(()) => {
                reconnected = true;
                eprintln!("{}", "Reset: Succeeded.".green().bold());
                if had_ephemeral_state {
                    eprintln!(
                        "{}",
                        "Note: Previous session state (temp tables / transaction) was lost on disconnect."
                            .yellow()
                    );
                }
            }
            Err(e) => {
                eprintln!("{}", format!("Reset: Failed: {}", e).red().bold());
                crate::logger::log_error("Connection reset failed", &e);
                return QueryOutcome {
                    succeeded: false,
                    reconnected: false,
                };
            }
        }
    }

    let query_res = run_cancellable_query(conn, query, state).await;

    match query_res {
        Some(Ok(())) => QueryOutcome {
            succeeded: true,
            reconnected,
        },
        None => QueryOutcome {
            succeeded: false,
            reconnected,
        },
        Some(Err(e)) => {
            let err_msg = format!("{}", e);
            if err_msg.contains("canceling statement due to user request")
                || err_msg.contains("57014")
                || err_msg.contains("query was canceled")
            {
                eprintln!("{}", "Query canceled (Ctrl+C)".yellow().bold());
                return QueryOutcome {
                    succeeded: false,
                    reconnected,
                };
            }

            let lost_conn = conn.is_closed() || is_transport_disconnect_error(&err_msg);
            if lost_conn {
                eprintln!("{}", "The connection to the server was lost. Attempting reset: ...".yellow());
                match conn.reconnect().await {
                    Ok(()) => {
                        reconnected = true;
                        let can_auto_retry = !had_ephemeral_state && is_read_only_query(query);
                        if can_auto_retry {
                            eprintln!(
                                "{}",
                                "Reset: Succeeded. Retrying read-only query...".green().bold()
                            );
                            return match run_cancellable_query(conn, query, state).await {
                                Some(Ok(())) => QueryOutcome {
                                    succeeded: true,
                                    reconnected: true,
                                },
                                Some(Err(retry_err)) => {
                                    eprintln!("{}", format_repl_error(&retry_err).red().bold());
                                    crate::logger::log_error(
                                        "Query execution error (after retry)",
                                        &format!("{}\nSQL: {}", retry_err, query),
                                    );
                                    QueryOutcome {
                                        succeeded: false,
                                        reconnected: true,
                                    }
                                }
                                None => QueryOutcome {
                                    succeeded: false,
                                    reconnected: true,
                                },
                            };
                        } else {
                            eprintln!("{}", format_repl_error(&e).red().bold());
                            eprintln!("{}", "Reset: Succeeded.".green().bold());
                            if had_ephemeral_state {
                                eprintln!(
                                    "{}",
                                    "Note: Previous session state (temp tables / transaction) was lost; please re-run your statements."
                                        .yellow()
                                );
                            }
                        }
                    }
                    Err(re_err) => {
                        eprintln!("{}", format_repl_error(&e).red().bold());
                        eprintln!("{}", format!("Reset: Failed: {}", re_err).red().bold());
                        crate::logger::log_error("Connection reset failed", &re_err);
                    }
                }
            } else {
                eprintln!("{}", format_repl_error(&e).red().bold());
                crate::logger::log_error("Query execution error", &format!("{}\nSQL: {}", e, query));
            }

            QueryOutcome {
                succeeded: false,
                reconnected,
            }
        }
    }
}

fn is_permission_error(err: &tokio_postgres::Error) -> bool {
    if err.code() == Some(&tokio_postgres::error::SqlState::INSUFFICIENT_PRIVILEGE) {
        return true;
    }
    let msg = err.to_string().to_lowercase();
    msg.contains("permission denied")
        || msg.contains("must be superuser")
        || msg.contains("access denied")
}

fn collect_schema_objects(
    rows: std::result::Result<Vec<tokio_postgres::Row>, tokio_postgres::Error>,
    include_unqualified: bool,
    qualifier_prefix: Option<&str>,
) -> std::result::Result<Vec<String>, bool> {
    match rows {
        Ok(rows) => {
            let mut items = Vec::with_capacity(rows.len() * if include_unqualified { 2 } else { 1 });
            for r in rows {
                let schema: Option<String> = r.try_get(0).ok();
                let name: Option<String> = r.try_get(1).ok();
                if let Some(n) = name {
                    if include_unqualified {
                        items.push(n.clone());
                    }
                    if let Some(prefix) = qualifier_prefix {
                        items.push(format!("{}.{}", prefix, n));
                    } else if let Some(s) = schema {
                        items.push(format!("{}.{}", s, n));
                    }
                }
            }
            Ok(items)
        }
        Err(e) => Err(is_permission_error(&e)),
    }
}

/// Fetches schemas for a specific database (e.g. an external datashare database).
/// Returns `Err(true)` if catalog access was denied by permissions.
async fn fetch_database_schemas(
    client: &tokio_postgres::Client,
    dialect: &dyn Dialect,
    db: &str,
) -> std::result::Result<Vec<String>, bool> {
    let pattern = format!("{}.*", db.trim().replace('\'', "''"));
    let sql = dialect.list_schemas_query(Some(&pattern), false);
    match client.query(&sql, &[]).await {
        Ok(rows) => Ok(rows
            .into_iter()
            .filter_map(|r| r.try_get::<_, String>(0).ok())
            .collect()),
        Err(e) => Err(is_permission_error(&e)),
    }
}

/// Fetches column names for a single table (supports `db.schema.table`, `schema.table`, or `table`).
/// Returns `Err(true)` if catalog access was denied by permissions.
async fn fetch_table_columns(
    client: &tokio_postgres::Client,
    dialect: &dyn Dialect,
    table: &str,
) -> std::result::Result<Vec<String>, bool> {
    let clean = table.trim();
    let parts: Vec<&str> = clean.split('.').collect();
    if parts.len() >= 3 {
        if let Some(sql) = dialect.describe_all_columns_query(Some(parts[0]), Some(parts[1]), parts[2]) {
            return match client.query(&sql, &[]).await {
                Ok(rows) => Ok(rows
                    .into_iter()
                    .filter_map(|r| r.try_get::<_, String>(0).ok())
                    .collect()),
                Err(e) => Err(is_permission_error(&e)),
            };
        }
        return Ok(Vec::new());
    }

    let (schema, tbl_name) = match clean.split_once('.') {
        Some((s, t)) => (Some(s), t),
        None => (None, clean),
    };

    let sql = dialect.describe_table_query(schema, tbl_name, false);
    let mut cols = Vec::new();
    match client.query(&sql, &[]).await {
        Ok(rows) => {
            for r in rows {
                if let Ok(col) = r.try_get::<_, String>(0) {
                    cols.push(col);
                }
            }
        }
        Err(e) => return Err(is_permission_error(&e)),
    }

    if cols.is_empty() {
        if let Some(ext_sql) = dialect.describe_external_table_query(schema, tbl_name) {
            if let Ok(rows) = client.query(&ext_sql, &[]).await {
                for r in rows {
                    if let Ok(col) = r.try_get::<_, String>(0) {
                        cols.push(col);
                    }
                }
            }
        }
    }

    if cols.is_empty() {
        if let Some(svv_sql) = dialect.describe_all_columns_query(None, schema, tbl_name) {
            if let Ok(rows) = client.query(&svv_sql, &[]).await {
                for r in rows {
                    if let Ok(col) = r.try_get::<_, String>(0) {
                        cols.push(col);
                    }
                }
            }
        }
    }

    Ok(cols)
}

/// Fetches tables, views, and functions/procedures for a single schema (`schema` or `db.schema`).
/// Returns `Err(true)` if catalog access was denied by permissions.
async fn fetch_schema_objects(
    client: &tokio_postgres::Client,
    dialect: &dyn Dialect,
    schema: &str,
    include_unqualified: bool,
) -> std::result::Result<(Vec<String>, Vec<String>, Vec<String>), bool> {
    let is_cross_db = schema.contains('.');
    let pattern = format!("{}.*", schema.replace('\'', "''"));
    let tbl_sql = dialect.list_tables_query(Some(&pattern), false);
    let view_sql = dialect.list_views_query(Some(&pattern), false);

    let (res_tbl, res_view, res_fn) = if is_cross_db {
        let (t, v) = tokio::join!(client.query(&tbl_sql, &[]), client.query(&view_sql, &[]));
        (t, v, None)
    } else {
        let fn_sql = dialect.list_functions_query(Some(&pattern), false);
        let (t, v, f) = tokio::join!(
            client.query(&tbl_sql, &[]),
            client.query(&view_sql, &[]),
            client.query(&fn_sql, &[]),
        );
        (t, v, Some(f))
    };

    let prefix_override = if is_cross_db { Some(schema) } else { None };
    let mut perm_denied_count = 0;
    let tables = match collect_schema_objects(res_tbl, include_unqualified, prefix_override) {
        Ok(v) => v,
        Err(true) => {
            perm_denied_count += 1;
            Vec::new()
        }
        Err(false) => Vec::new(),
    };
    let views = match collect_schema_objects(res_view, include_unqualified, prefix_override) {
        Ok(v) => v,
        Err(true) => {
            perm_denied_count += 1;
            Vec::new()
        }
        Err(false) => Vec::new(),
    };
    let functions = match res_fn {
        Some(rf) => match collect_schema_objects(rf, include_unqualified, None) {
            Ok(v) => v,
            Err(true) => {
                perm_denied_count += 1;
                Vec::new()
            }
            Err(false) => Vec::new(),
        },
        None => Vec::new(),
    };

    if perm_denied_count == if is_cross_db { 2 } else { 3 } {
        return Err(true);
    }

    Ok((tables, views, functions))
}

pub async fn preload_cache(conn: &DbConnection, completer: &SqlCompleter) {
    completer.reset_cache();
    let _notice_guard = conn.suppress_notices_guard();

    // Determine default schema and current database first; bail out silently if catalog access is denied.
    let (default_schema, current_db) =
        match conn.client.query("SELECT current_schema(), current_database();", &[]).await {
            Ok(rows) => {
                let row = rows.first();
                let sch = row
                    .and_then(|r| r.try_get::<_, Option<String>>(0).ok())
                    .flatten()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "public".to_string());
                let db = row
                    .and_then(|r| r.try_get::<_, Option<String>>(1).ok())
                    .flatten()
                    .unwrap_or_default();
                (sch, db)
            }
            Err(e) => {
                if is_permission_error(&e) {
                    completer.mark_catalog_access_denied();
                }
                return;
            }
        };

    completer.set_current_database(&current_db);

    let schema_sql = conn.dialect.list_schemas_query(None, false);
    let db_sql = conn.dialect.list_databases_query(None, false);

    let (obj_res, res_schema, res_db) = tokio::join!(
        fetch_schema_objects(&conn.client, &*conn.dialect, &default_schema, true),
        conn.client.query(&schema_sql, &[]),
        conn.client.query(&db_sql, &[]),
    );

    let (tables, views, functions) = match obj_res {
        Ok(objs) => objs,
        Err(true) => {
            completer.mark_catalog_access_denied();
            return;
        }
        Err(false) => (Vec::new(), Vec::new(), Vec::new()),
    };

    let mut schemas = Vec::new();
    match res_schema {
        Ok(rows) => {
            for r in rows {
                if let Ok(s) = r.try_get::<_, String>(0) {
                    schemas.push(s);
                }
            }
        }
        Err(e) if is_permission_error(&e) => {
            completer.mark_catalog_access_denied();
        }
        Err(_) => {}
    }

    let mut databases = Vec::new();
    if let Ok(rows) = res_db {
        for r in rows {
            if let Ok(db) = r.try_get::<_, String>(0) {
                databases.push(db);
            }
        }
    }

    completer.update_cache(tables, schemas, views, databases, Vec::new());
    completer.set_functions(functions);
    completer.mark_schema_loaded(&default_schema);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_session_tracker_temp_and_tx() {
        let mut tracker = SessionTracker::default();
        assert!(!tracker.needs_keepalive());

        tracker.on_query("SELECT * FROM users;");
        assert!(!tracker.needs_keepalive());

        tracker.on_query("BEGIN;");
        assert!(tracker.needs_keepalive());

        tracker.on_query("COMMIT;");
        assert!(!tracker.needs_keepalive());

        tracker.on_query("CREATE TEMP TABLE tmp_ids (id int);");
        assert!(tracker.needs_keepalive());

        tracker.on_reconnect();
        assert!(!tracker.needs_keepalive());
    }

    #[test]
    fn test_is_read_only_query() {
        assert!(is_read_only_query("SELECT * FROM users;"));
        assert!(is_read_only_query("-- comment\nWITH cte AS (SELECT 1) SELECT * FROM cte;"));
        assert!(is_read_only_query("SHOW search_path;"));
        assert!(is_read_only_query("EXPLAIN SELECT 1;"));

        assert!(!is_read_only_query("INSERT INTO users VALUES (1);"));
        assert!(!is_read_only_query("UPDATE users SET name = 'a';"));
        assert!(!is_read_only_query("DELETE FROM users;"));
        assert!(!is_read_only_query("CREATE TEMP TABLE t (id int);"));
        assert!(!is_read_only_query("WITH d AS (DELETE FROM t) SELECT 1;"));
    }

    #[test]
    fn test_is_transport_disconnect_error() {
        assert!(is_transport_disconnect_error("connection closed"));
        assert!(is_transport_disconnect_error("Broken pipe"));
        assert!(is_transport_disconnect_error("Connection reset by peer"));

        assert!(!is_transport_disconnect_error(
            "ERROR: canceling statement due to statement timeout (57014)"
        ));
        assert!(!is_transport_disconnect_error(
            "FATAL: terminating connection due to administrator command"
        ));
    }

    #[test]
    fn test_format_repl_error_avoids_duplicate_prefix() {
        assert_eq!(
            format_repl_error(&"ERROR:  column \"x\" does not exist"),
            "ERROR:  column \"x\" does not exist"
        );
        assert_eq!(
            format_repl_error(&"connection closed"),
            "ERROR: connection closed"
        );
    }

    #[test]
    fn test_process_repl_line_multiline_query_preserves_newlines() {
        let mut buf = String::new();

        assert_eq!(process_repl_line(&mut buf, ""), ReplLineAction::Ignore);
        assert_eq!(process_repl_line(&mut buf, "\\dt"), ReplLineAction::MetaOrHelp);
        assert_eq!(process_repl_line(&mut buf, "help"), ReplLineAction::MetaOrHelp);

        assert_eq!(
            process_repl_line(&mut buf, "select count(*)"),
            ReplLineAction::IncompleteQuery
        );
        assert_eq!(
            process_repl_line(&mut buf, "from table_1"),
            ReplLineAction::IncompleteQuery
        );
        assert_eq!(
            process_repl_line(&mut buf, ";"),
            ReplLineAction::CompleteQuery("select count(*)\nfrom table_1\n;".to_string())
        );
        assert!(buf.is_empty());
    }

    #[test]
    fn test_process_repl_line_preserves_indentation_and_handles_recalled_multiline() {
        let mut buf = String::new();

        assert_eq!(
            process_repl_line(&mut buf, "select count(*)"),
            ReplLineAction::IncompleteQuery
        );
        assert_eq!(
            process_repl_line(&mut buf, "  from table_1   "),
            ReplLineAction::IncompleteQuery
        );
        assert_eq!(
            process_repl_line(&mut buf, "  ;  "),
            ReplLineAction::CompleteQuery("select count(*)\n  from table_1\n  ;".to_string())
        );

        // Recalled multiline entry submitted as-is
        assert_eq!(
            process_repl_line(&mut buf, "select count(*)\nfrom table_1\n;"),
            ReplLineAction::CompleteQuery("select count(*)\nfrom table_1\n;".to_string())
        );
        assert!(buf.is_empty());

        // Recalled multiline entry edited to remove trailing semicolon continues prompting
        assert_eq!(
            process_repl_line(&mut buf, "select count(*)\nfrom table_1"),
            ReplLineAction::IncompleteQuery
        );
        assert_eq!(
            process_repl_line(&mut buf, "where id > 0;"),
            ReplLineAction::CompleteQuery(
                "select count(*)\nfrom table_1\nwhere id > 0;".to_string()
            )
        );
    }

    #[test]
    fn test_multiline_history_round_trip() {
        use rustyline::history::{DefaultHistory, History, SearchDirection};

        let temp_path = std::env::temp_dir().join(format!(
            "rsql_multiline_history_test_{}.txt",
            std::process::id()
        ));
        let entry = "select count(*)\nfrom table_1\n;";

        {
            let mut rl: Editor<RsqlHelper, DefaultHistory> = Editor::new().unwrap();
            rl.add_history_entry(entry).unwrap();
            rl.save_history(&temp_path).unwrap();
        }

        let mut rl_loaded: Editor<RsqlHelper, DefaultHistory> = Editor::new().unwrap();
        rl_loaded.load_history(&temp_path).unwrap();
        let recalled = rl_loaded
            .history()
            .get(0, SearchDirection::Forward)
            .unwrap()
            .expect("expected saved multiline history entry");
        assert_eq!(recalled.entry, entry);

        let _ = std::fs::remove_file(&temp_path);
    }
}
