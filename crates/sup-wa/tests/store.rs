//! whatsapp-rust's own store runs on Sup's SQLCipher build: both link one
//! libsqlite3-sys. Runs offline, with no server and no account.
#![cfg(feature = "whatsapp")]

use diesel::RunQueryDsl;
use whatsapp_rust_sqlite_storage::{SqliteDatabase, SqliteDatabaseConfig};

fn keyed(key: String) -> SqliteDatabaseConfig {
    SqliteDatabaseConfig::default().with_connection_init(move |conn| {
        diesel::sql_query(format!("PRAGMA key = \"x'{key}'\";")).execute(conn)?;
        diesel::sql_query("SELECT count(*) FROM sqlite_master;").execute(conn)?;
        Ok(())
    })
}

#[tokio::test]
async fn library_store_opens_keyed_and_stays_encrypted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");
    let url = path.to_string_lossy().into_owned();
    let key = sup_store::Key::random().unwrap();
    {
        let db = SqliteDatabase::open(&url, keyed(key.hex()))
            .await
            .expect("keyed open runs migrations");
        let _store = db.store(1);
        assert!(db.list_devices().await.unwrap().is_empty());
    }
    let bytes = std::fs::read(&path).unwrap();
    assert!(
        !bytes.windows(15).any(|w| w == b"SQLite format 3"),
        "pages are encrypted"
    );
    let wrong = sup_store::Key::random().unwrap();
    assert!(
        SqliteDatabase::open(&url, keyed(wrong.hex()))
            .await
            .is_err(),
        "a wrong key fails"
    );
    assert!(
        SqliteDatabase::open(&url, keyed(key.hex())).await.is_ok(),
        "the right key reopens it"
    );
}
