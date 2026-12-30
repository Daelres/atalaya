//! SQLite state with forward only migrations tracked in `user_version`.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::model::{Repo, Space, Tab};
use crate::{Error, Result};

/// One entry per schema version, applied in order. Never edit a released one.
const MIGRATIONS: &[&str] = &[
    "
    CREATE TABLE repos (
        name TEXT PRIMARY KEY,
        path TEXT NOT NULL UNIQUE
    );
    CREATE TABLE spaces (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        repo TEXT NOT NULL REFERENCES repos(name),
        name TEXT NOT NULL UNIQUE,
        branch TEXT NOT NULL,
        path TEXT NOT NULL UNIQUE,
        base TEXT
    );
    CREATE TABLE tabs (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        space_id INTEGER NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
        name TEXT NOT NULL,
        agent TEXT,
        command TEXT NOT NULL,
        UNIQUE (space_id, name)
    );
",
    "
    CREATE TABLE trust (
        repo TEXT PRIMARY KEY REFERENCES repos(name) ON DELETE CASCADE,
        hash TEXT NOT NULL
    );
",
];

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        Self::from_connection(Connection::open(path)?)
    }

    fn from_connection(mut conn: Connection) -> Result<Self> {
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL;")?;
        migrate(&mut conn, MIGRATIONS)?;
        Ok(Store { conn })
    }

    pub fn add_repo(&self, repo: &Repo) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO repos (name, path) VALUES (?1, ?2)",
                params![repo.name, path_text(&repo.path)?],
            )
            .map_err(|e| conflict(e, "a repository with that name or path is registered"))?;
        Ok(())
    }

    pub fn repos(&self) -> Result<Vec<Repo>> {
        self.query("SELECT name, path FROM repos ORDER BY name", [], repo_row)
    }

    pub fn repo(&self, name: &str) -> Result<Repo> {
        self.conn
            .query_row(
                "SELECT name, path FROM repos WHERE name = ?1",
                [name],
                repo_row,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("repository {name:?} is not registered")))
    }

    pub fn remove_repo(&self, name: &str) -> Result<()> {
        self.repo(name)?;
        self.conn
            .execute("DELETE FROM repos WHERE name = ?1", [name])
            .map_err(|e| conflict(e, "the repository still has spaces"))?;
        Ok(())
    }

    pub fn trust(&self, repo: &str, hash: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO trust (repo, hash) VALUES (?1, ?2)
             ON CONFLICT (repo) DO UPDATE SET hash = ?2",
            params![repo, hash],
        )?;
        Ok(())
    }

    pub fn trusted_hash(&self, repo: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT hash FROM trust WHERE repo = ?1", [repo], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn add_space(
        &self,
        repo: &str,
        name: &str,
        branch: &str,
        path: &Path,
        base: Option<&str>,
    ) -> Result<Space> {
        self.conn
            .execute(
                "INSERT INTO spaces (repo, name, branch, path, base) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![repo, name, branch, path_text(path)?, base],
            )
            .map_err(|e| conflict(e, "that space already exists"))?;
        self.space(&self.conn.last_insert_rowid().to_string())
    }

    pub fn spaces(&self) -> Result<Vec<Space>> {
        self.query(
            "SELECT id, repo, name, branch, path, base FROM spaces ORDER BY name",
            [],
            space_row,
        )
    }

    /// Finds a space by numeric id or by name.
    pub fn space(&self, key: &str) -> Result<Space> {
        let sql = "SELECT id, repo, name, branch, path, base FROM spaces WHERE ";
        let found = match key.parse::<i64>() {
            Ok(id) => self
                .conn
                .query_row(&format!("{sql} id = ?1"), [id], space_row),
            Err(_) => self
                .conn
                .query_row(&format!("{sql} name = ?1"), [key], space_row),
        };
        found
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("no space {key:?}")))
    }

    pub fn remove_space(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM spaces WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn add_tab(&self, tab: &Tab) -> Result<Tab> {
        self.conn
            .execute(
                "INSERT INTO tabs (space_id, name, agent, command) VALUES (?1, ?2, ?3, ?4)",
                params![
                    tab.space_id,
                    tab.name,
                    tab.agent.map(|a| a.as_str()),
                    serde_json::to_string(&tab.command)?
                ],
            )
            .map_err(|e| conflict(e, "the space already has a tab with that name"))?;
        self.tab(self.conn.last_insert_rowid())
    }

    pub fn tabs(&self) -> Result<Vec<Tab>> {
        self.query(
            "SELECT id, space_id, name, agent, command FROM tabs ORDER BY space_id, id",
            [],
            tab_row,
        )
    }

    pub fn tab(&self, id: i64) -> Result<Tab> {
        self.conn
            .query_row(
                "SELECT id, space_id, name, agent, command FROM tabs WHERE id = ?1",
                [id],
                tab_row,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("no tab {id}")))
    }

    pub fn rename_tab(&self, id: i64, name: &str) -> Result<Tab> {
        self.tab(id)?;
        self.conn
            .execute("UPDATE tabs SET name = ?2 WHERE id = ?1", params![id, name])
            .map_err(|e| conflict(e, "the space already has a tab with that name"))?;
        self.tab(id)
    }

    pub fn remove_tab(&self, id: i64) -> Result<()> {
        self.conn.execute("DELETE FROM tabs WHERE id = ?1", [id])?;
        Ok(())
    }

    fn query<T, P: rusqlite::Params>(
        &self,
        sql: &str,
        params: P,
        map: fn(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params, map)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

fn migrate(conn: &mut Connection, migrations: &[&str]) -> Result<()> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if current < 0 || current as usize > migrations.len() {
        return Err(Error::Conflict(format!(
            "the database is at version {current}, newer than this build supports"
        )));
    }
    for (index, sql) in migrations.iter().enumerate().skip(current as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", index as i64 + 1)?;
        tx.commit()?;
    }
    Ok(())
}

fn conflict(error: rusqlite::Error, message: &str) -> Error {
    match error.sqlite_error_code() {
        Some(rusqlite::ErrorCode::ConstraintViolation) => Error::Conflict(message.to_string()),
        _ => Error::State(error),
    }
}

fn path_text(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| Error::invalid("path is not valid UTF-8"))
}

fn repo_row(row: &Row<'_>) -> rusqlite::Result<Repo> {
    Ok(Repo {
        name: row.get(0)?,
        path: PathBuf::from(row.get::<_, String>(1)?),
    })
}

fn space_row(row: &Row<'_>) -> rusqlite::Result<Space> {
    Ok(Space {
        id: row.get(0)?,
        repo: row.get(1)?,
        name: row.get(2)?,
        branch: row.get(3)?,
        path: PathBuf::from(row.get::<_, String>(4)?),
        base: row.get(5)?,
    })
}

fn tab_row(row: &Row<'_>) -> rusqlite::Result<Tab> {
    let agent: Option<String> = row.get(3)?;
    let command: String = row.get(4)?;
    Ok(Tab {
        id: row.get(0)?,
        space_id: row.get(1)?,
        name: row.get(2)?,
        agent: agent.and_then(|a| a.parse().ok()),
        command: serde_json::from_str(&command).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
        })?,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::model::AgentKind;

    /// Minimal temporary directory, removed on drop.
    pub(crate) struct TempDir(PathBuf);

    impl TempDir {
        pub(crate) fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "atalaya-test-{}",
                crate::paths::random_hex(8).unwrap()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
        pub(crate) fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn data_survives_reopen() {
        let tmp = TempDir::new();
        let db = tmp.path().join("state.db");
        {
            let store = Store::open(&db).unwrap();
            store
                .add_repo(&Repo {
                    name: "r".into(),
                    path: "/r".into(),
                })
                .unwrap();
            let space = store
                .add_space("r", "r/x", "x", Path::new("/w/x"), Some("main"))
                .unwrap();
            store
                .add_tab(&Tab {
                    id: 0,
                    space_id: space.id,
                    name: "agent".into(),
                    agent: Some(AgentKind::Claude),
                    command: vec!["claude".into()],
                })
                .unwrap();
        }
        let store = Store::open(&db).unwrap();
        assert_eq!(store.space("r/x").unwrap().base.as_deref(), Some("main"));
        assert_eq!(store.tabs().unwrap()[0].agent, Some(AgentKind::Claude));
        assert_eq!(store.remove_repo("r").unwrap_err().code(), "conflict");
        store.remove_space(1).unwrap();
        assert!(store.tabs().unwrap().is_empty(), "tabs cascade");
        store.remove_repo("r").unwrap();
    }

    #[test]
    fn migrations_apply_in_order_and_refuse_newer_databases() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn, &["CREATE TABLE a (x)"]).unwrap();
        migrate(&mut conn, &["CREATE TABLE a (x)", "ALTER TABLE a ADD y"]).unwrap();
        conn.execute("INSERT INTO a (x, y) VALUES (1, 2)", [])
            .unwrap();
        assert!(migrate(&mut conn, &["CREATE TABLE a (x)"]).is_err());
    }
}
