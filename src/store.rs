use crate::ingest::{Event, invalid, parse, read_line};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::{
    fs,
    io::{self, BufRead},
    path::Path,
    time::Duration,
};

const APPLICATION_ID: i32 = 0x41494d31;
const SCHEMA_VERSION: i32 = 1;

pub struct Store {
    connection: Connection,
}

fn db_error(error: rusqlite::Error) -> io::Error {
    io::Error::other(format!(
        "database operation failed ({:?})",
        error.sqlite_error_code()
    ))
}

impl Store {
    pub fn open(path: &Path) -> io::Result<Self> {
        Self::open_file(path, false)
    }

    pub fn open_existing(path: &Path) -> io::Result<Self> {
        Self::open_file(path, true)
    }

    fn open_file(path: &Path, read_only: bool) -> io::Result<Self> {
        let created = match fs::symlink_metadata(path) {
            Ok(metadata) => {
                if !metadata.is_file() || metadata.file_type().is_symlink() {
                    return Err(invalid("database must be a regular file, not a symlink"));
                }
                #[cfg(unix)]
                if metadata.permissions().mode() & 0o077 != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "database permissions must exclude group and other users (chmod 600)",
                    ));
                }
                false
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound && !read_only => {
                let mut options = fs::OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                options.mode(0o600);
                options.open(path)?;
                true
            }
            Err(e) => return Err(e),
        };
        let flags = if read_only {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        } else {
            OpenFlags::SQLITE_OPEN_READ_WRITE
        };
        let result = Connection::open_with_flags(path, flags)
            .map_err(db_error)
            .and_then(|connection| Self::initialize(connection, created));
        if created && result.is_err() {
            let _ = fs::remove_file(path);
        }
        result
    }

    fn initialize(connection: Connection, created: bool) -> io::Result<Self> {
        connection
            .busy_timeout(Duration::from_secs(5))
            .map_err(db_error)?;
        if created {
            connection.execute_batch(&format!(
                "BEGIN IMMEDIATE;
                 PRAGMA application_id={APPLICATION_ID}; PRAGMA user_version={SCHEMA_VERSION};
                 CREATE TABLE sessions(id TEXT PRIMARY KEY) WITHOUT ROWID;
                 CREATE TABLE events(session_id TEXT NOT NULL REFERENCES sessions(id), uuid TEXT NOT NULL,
                     kind TEXT NOT NULL, sidechain INTEGER NOT NULL, metadata TEXT NOT NULL,
                     PRIMARY KEY(session_id,uuid)) WITHOUT ROWID;
                 CREATE TABLE messages(session_id TEXT NOT NULL REFERENCES sessions(id), id TEXT NOT NULL,
                     input_tokens INTEGER, output_tokens INTEGER, cache_creation INTEGER, cache_read INTEGER,
                     usage_conflict INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(session_id,id)) WITHOUT ROWID;
                 CREATE TABLE tools(session_id TEXT NOT NULL REFERENCES sessions(id), id TEXT NOT NULL,
                     name TEXT NOT NULL, PRIMARY KEY(session_id,id)) WITHOUT ROWID;
                 CREATE TABLE results(session_id TEXT NOT NULL REFERENCES sessions(id), id TEXT NOT NULL,
                     is_error INTEGER NOT NULL, PRIMARY KEY(session_id,id)) WITHOUT ROWID;
                 COMMIT;"
            )).map_err(db_error)?;
        } else {
            let app: i32 = connection
                .query_row("PRAGMA application_id", [], |r| r.get(0))
                .map_err(db_error)?;
            let version: i32 = connection
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .map_err(db_error)?;
            if app != APPLICATION_ID || version != SCHEMA_VERSION {
                return Err(invalid(
                    "not an AI Monitor database or unsupported schema version",
                ));
            }
        }
        connection.execute_batch("PRAGMA foreign_keys=ON; PRAGMA cache_size=-2048; PRAGMA temp_store=FILE; PRAGMA trusted_schema=OFF;").map_err(db_error)?;
        Ok(Self { connection })
    }

    pub fn import(&mut self, mut reader: impl BufRead) -> io::Result<Value> {
        let tx = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_error)?;
        let mut line = Vec::new();
        let (mut records, mut bytes, mut inserted, mut duplicates, mut skipped) =
            (0_u64, 0_u64, 0_u64, 0_u64, 0_u64);
        loop {
            let number = records + 1;
            let size = read_line(&mut reader, &mut line)
                .map_err(|e| io::Error::new(e.kind(), format!("line {number}: {e}")))?;
            if size == 0 {
                break;
            }
            records += 1;
            bytes += size as u64;
            match parse(&line).map_err(|e| invalid(format!("line {number}: {e}")))? {
                None => skipped += 1,
                Some(event) => {
                    if Self::insert(&tx, &event)
                        .map_err(|e| io::Error::new(e.kind(), format!("line {number}: {e}")))?
                    {
                        inserted += 1;
                    } else {
                        duplicates += 1;
                    }
                }
            }
        }
        tx.commit().map_err(db_error)?;
        Ok(
            json!({"records":records,"bytes":bytes,"inserted":inserted,"duplicates":duplicates,"skipped":skipped}),
        )
    }

    fn insert(tx: &Transaction<'_>, event: &Event) -> io::Result<bool> {
        let previous: Option<String> = tx
            .query_row(
                "SELECT metadata FROM events WHERE session_id=?1 AND uuid=?2",
                params![event.session, event.uuid],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        if let Some(previous) = previous {
            if previous != event.metadata {
                return Err(invalid(
                    "conflicting metadata for an existing event identity",
                ));
            }
            return Ok(false);
        }
        tx.execute(
            "INSERT INTO sessions(id) VALUES(?1) ON CONFLICT DO NOTHING",
            [&event.session],
        )
        .map_err(db_error)?;
        tx.execute(
            "INSERT INTO events VALUES(?1,?2,?3,?4,?5)",
            params![
                event.session,
                event.uuid,
                event.kind,
                event.sidechain,
                event.metadata
            ],
        )
        .map_err(db_error)?;
        if let Some(id) = event
            .message_id
            .as_ref()
            .filter(|_| event.kind == "assistant")
        {
            let previous: Option<([Option<i64>; 4], bool)> = tx.query_row(
                "SELECT input_tokens,output_tokens,cache_creation,cache_read,usage_conflict FROM messages WHERE session_id=?1 AND id=?2",
                params![event.session, id], |r| Ok(([r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?],r.get(4)?)),
            ).optional().map_err(db_error)?;
            let (mut usage, mut conflict) = previous.unwrap_or(([None; 4], false));
            for (saved, observed) in usage.iter_mut().zip(event.usage) {
                if let (Some(a), Some(b)) = (*saved, observed) {
                    conflict |= a != b;
                }
                *saved = (*saved).max(observed);
            }
            tx.execute(
                "INSERT INTO messages VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(session_id,id) DO UPDATE SET input_tokens=excluded.input_tokens,output_tokens=excluded.output_tokens,cache_creation=excluded.cache_creation,cache_read=excluded.cache_read,usage_conflict=excluded.usage_conflict",
                params![event.session,id,usage[0],usage[1],usage[2],usage[3],conflict],
            ).map_err(db_error)?;
        }
        for (id, name) in &event.tools {
            let previous: Option<String> = tx
                .query_row(
                    "SELECT name FROM tools WHERE session_id=?1 AND id=?2",
                    params![event.session, id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(db_error)?;
            if previous.as_ref().is_some_and(|p| p != name) {
                return Err(invalid(
                    "conflicting tool name for an existing tool identity",
                ));
            }
            tx.execute(
                "INSERT INTO tools VALUES(?1,?2,?3) ON CONFLICT DO NOTHING",
                params![event.session, id, name],
            )
            .map_err(db_error)?;
        }
        for (id, is_error) in &event.results {
            let previous: Option<bool> = tx
                .query_row(
                    "SELECT is_error FROM results WHERE session_id=?1 AND id=?2",
                    params![event.session, id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(db_error)?;
            if previous.is_some_and(|p| p != *is_error) {
                return Err(invalid(
                    "conflicting outcome for an existing tool result identity",
                ));
            }
            tx.execute(
                "INSERT INTO results VALUES(?1,?2,?3) ON CONFLICT DO NOTHING",
                params![event.session, id, is_error],
            )
            .map_err(db_error)?;
        }
        Ok(true)
    }

    pub fn sessions(&self, limit: u32, offset: u64) -> io::Result<Value> {
        if !(1..=1000).contains(&limit) || offset > i64::MAX as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "limit must be 1..1000 and offset must fit a signed 64-bit integer",
            ));
        }
        let mut statement = self
            .connection
            .prepare(
                "SELECT s.id, (SELECT count(*) FROM events e WHERE e.session_id=s.id),
             (SELECT count(*) FROM messages m WHERE m.session_id=s.id),
             (SELECT count(*) FROM tools t WHERE t.session_id=s.id)
             FROM sessions s ORDER BY s.id LIMIT ?1 OFFSET ?2",
            )
            .map_err(db_error)?;
        let rows = statement
            .query_map(params![limit + 1, offset as i64], |r| {
                Ok(json!({
                    "session_id":r.get::<_,String>(0)?,"records":r.get::<_,i64>(1)?,
                    "assistant_messages":r.get::<_,i64>(2)?,"tool_calls":r.get::<_,i64>(3)?
                }))
            })
            .map_err(db_error)?;
        let mut sessions = rows.collect::<Result<Vec<_>, _>>().map_err(db_error)?;
        let has_more = sessions.len() > limit as usize;
        sessions.truncate(limit as usize);
        Ok(
            json!({"sessions":sessions,"has_more":has_more,"next_offset":if has_more { Some(offset+limit as u64) } else {None}}),
        )
    }

    pub fn report(&self, session: &str) -> io::Result<Value> {
        let exists: bool = self
            .connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1)",
                [session],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if !exists {
            return Err(io::Error::new(io::ErrorKind::NotFound, "session not found"));
        }
        let (records, users, assistants, sidechains): (i64,i64,i64,i64) = self.connection.query_row(
            "SELECT count(*),coalesce(sum(kind='user'),0),coalesce(sum(kind='assistant'),0),coalesce(sum(sidechain),0) FROM events WHERE session_id=?1",
            [session], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
        ).map_err(db_error)?;
        let usage = self.connection.query_row(
            "SELECT count(*),sum(input_tokens),sum(output_tokens),sum(cache_creation),sum(cache_read),sum(usage_conflict),count(input_tokens),count(output_tokens) FROM messages WHERE session_id=?1",
            [session], |r| Ok(json!({"assistant_messages":r.get::<_,i64>(0)?,
                "input_tokens":r.get::<_,Option<i64>>(1)?,"output_tokens":r.get::<_,Option<i64>>(2)?,
                "cache_creation_input_tokens":r.get::<_,Option<i64>>(3)?,"cache_read_input_tokens":r.get::<_,Option<i64>>(4)?,
                "messages_with_conflicting_usage":r.get::<_,Option<i64>>(5)?.unwrap_or(0),
                "messages_with_input_usage":r.get::<_,i64>(6)?,"messages_with_output_usage":r.get::<_,i64>(7)?,
                "aggregation":"per-message maxima of observed assistant metadata",
                "output_tokens_complete":false,"billing_total":false})),
        ).map_err(db_error)?;
        let (tool_calls, tool_results, tool_errors): (i64,i64,i64) = self.connection.query_row(
            "SELECT (SELECT count(*) FROM tools WHERE session_id=?1),(SELECT count(*) FROM results WHERE session_id=?1),(SELECT coalesce(sum(is_error),0) FROM results WHERE session_id=?1)",
            [session], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
        ).map_err(db_error)?;
        let mut statement = self.connection.prepare("SELECT name,count(*) FROM tools WHERE session_id=?1 GROUP BY name ORDER BY name LIMIT 1001").map_err(db_error)?;
        let rows = statement
            .query_map([session], |r| {
                Ok(json!({"name":r.get::<_,String>(0)?,"calls":r.get::<_,i64>(1)?}))
            })
            .map_err(db_error)?;
        let mut tools = rows.collect::<Result<Vec<_>, _>>().map_err(db_error)?;
        let tools_truncated = tools.len() > 1000;
        tools.truncate(1000);
        Ok(
            json!({"session_id":session,"records":records,"user_records":users,"assistant_records":assistants,
            "sidechain_records":sidechains,"reported_usage":usage,"tool_calls":tool_calls,"tool_results":tool_results,
            "tool_errors":tool_errors,"tools":tools,"tools_truncated":tools_truncated,
            "scope":"observed imported records, including sidechains; not a reconstructed active conversation"}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Store {
        Store::initialize(Connection::open_in_memory().unwrap(), true).unwrap()
    }
    fn assistant(uuid: &str, message: &str, output: i64) -> String {
        json!({"type":"assistant","sessionId":"s","uuid":uuid,"message":{"id":message,"content":[
            {"type":"text","text":"SECRET_RESPONSE"},{"type":"tool_use","id":"tool-1","name":"Read","input":{"path":"SECRET_PATH"}}
        ],"usage":{"input_tokens":10,"output_tokens":output,"cache_read_input_tokens":20}}}).to_string()+"\n"
    }

    #[test]
    fn deduplicates_events_messages_and_tools_without_retaining_content() {
        let mut store = store();
        let input = assistant("u1", "m1", 1) + &assistant("u2", "m1", 2);
        assert_eq!(store.import(input.as_bytes()).unwrap()["inserted"], 2);
        assert_eq!(store.import(input.as_bytes()).unwrap()["duplicates"], 2);
        let report = store.report("s").unwrap();
        assert_eq!(report["records"], 2);
        assert_eq!(report["tool_calls"], 1);
        assert_eq!(report["reported_usage"]["assistant_messages"], 1);
        assert_eq!(report["reported_usage"]["input_tokens"], 10);
        assert_eq!(report["reported_usage"]["output_tokens"], 2);
        assert_eq!(
            report["reported_usage"]["messages_with_conflicting_usage"],
            1
        );
        let metadata: String = store
            .connection
            .query_row("SELECT metadata FROM events LIMIT 1", [], |r| r.get(0))
            .unwrap();
        assert!(!metadata.contains("SECRET"));
    }

    #[test]
    fn rolls_back_every_record_on_invalid_or_partial_input_and_conflicts() {
        let mut store = store();
        for suffix in ["not json\n", "{}", "{\"type\":\"assistant\"}\n"] {
            assert!(
                store
                    .import((assistant("u1", "m1", 1) + suffix).as_bytes())
                    .is_err()
            );
            assert!(
                store.sessions(100, 0).unwrap()["sessions"]
                    .as_array()
                    .unwrap()
                    .is_empty()
            );
        }
        store.import(assistant("u1", "m1", 1).as_bytes()).unwrap();
        let conflict = assistant("u2", "m2", 1) + &assistant("u1", "changed", 1);
        assert!(store.import(conflict.as_bytes()).is_err());
        assert_eq!(store.report("s").unwrap()["records"], 1);
    }

    #[test]
    fn distinguishes_missing_usage_and_counts_tool_results_separately_from_prompts() {
        let mut store = store();
        let input = concat!(
            "{\"type\":\"user\",\"sessionId\":\"s\",\"uuid\":\"u\",\"message\":{\"content\":[{\"type\":\"tool_result\",\"tool_use_id\":\"t\",\"is_error\":true,\"content\":\"SECRET\"}]}}\n",
            "{\"type\":\"progress\",\"data\":\"SECRET\"}\n"
        );
        let result = store.import(input.as_bytes()).unwrap();
        assert_eq!(result["skipped"], 1);
        let report = store.report("s").unwrap();
        assert_eq!(report["tool_results"], 1);
        assert_eq!(report["tool_errors"], 1);
        assert!(report["reported_usage"]["input_tokens"].is_null());
        assert!(!report.to_string().contains("SECRET"));
    }

    #[test]
    fn paginates_and_rejects_unknown_schema() {
        let store = store();
        for id in ["a", "b", "c"] {
            store
                .connection
                .execute("INSERT INTO sessions VALUES(?1)", [id])
                .unwrap();
        }
        let first = store.sessions(2, 0).unwrap();
        assert_eq!(first["sessions"].as_array().unwrap().len(), 2);
        assert_eq!(first["next_offset"], 2);
        assert_eq!(
            store.sessions(2, 2).unwrap()["sessions"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(store.sessions(0, 0).is_err());
        assert!(Store::initialize(Connection::open_in_memory().unwrap(), false).is_err());
    }
}
