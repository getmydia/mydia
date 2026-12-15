//! Backend-specific SQL fragments from `mydia_db::dialect`.

use mydia_db::Backend;
use mydia_db::dialect::json_text;
use mydia_db::harness::{TestDb, backends};
use mydia_db::types::JsonMap;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use sea_orm::{ConnectionTrait, StatementBuilder};

#[tokio::test]
async fn json_text_extracts_nested_text() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        let conn = db.db().conn();
        let json_type = match backend {
            Backend::Sqlite => "TEXT",
            Backend::Postgres => "jsonb",
        };
        conn.execute_unprepared(&format!(
            "CREATE TABLE scratch (id INTEGER, data {json_type})"
        ))
        .await
        .unwrap();
        let doc = serde_json::json!({
            "a": {"b": "x", "it's": {"c.d": "quoted"}},
            "n": 1
        });
        let insert = Query::insert()
            .into_table(Alias::new("scratch"))
            .columns([Alias::new("id"), Alias::new("data")])
            .values([1.into(), JsonMap(doc).into()])
            .unwrap()
            .to_owned();
        conn.execute(&insert).await.unwrap();

        let cases: &[(&[&str], Option<&str>)] = &[
            (&["a", "b"], Some("x")),
            (&["a", "it's", "c.d"], Some("quoted")),
            (&["a", "missing"], None),
        ];
        for (path, expected) in cases {
            let select = Query::select()
                .expr(json_text(backend, Expr::col(Alias::new("data")), path))
                .from(Alias::new("scratch"))
                .and_where(Expr::col(Alias::new("id")).eq(1))
                .to_owned();
            let row = conn
                .query_one(&select)
                .await
                .unwrap_or_else(|err| {
                    panic!(
                        "{backend:?} {}: {err}",
                        StatementBuilder::build(&select, &conn.get_database_backend())
                    )
                })
                .unwrap();
            let got: Option<String> = row.try_get_by_index(0).unwrap();
            assert_eq!(got.as_deref(), *expected, "{backend:?} {path:?}");
        }

        // Usable as a filter operand.
        let filtered = Query::select()
            .expr(Expr::col(Alias::new("id")))
            .from(Alias::new("scratch"))
            .and_where(json_text(backend, Expr::col(Alias::new("data")), &["a", "b"]).eq("x"))
            .to_owned();
        assert!(
            conn.query_one(&filtered).await.unwrap().is_some(),
            "{backend:?}"
        );
    }
}

/// Elixir stores `map` fields as JSON text in a `text` column on both
/// backends (`media_items.metadata`), so the Postgres form must accept text.
#[tokio::test]
async fn json_text_reads_json_stored_as_text() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        let conn = db.db().conn();
        conn.execute_unprepared("CREATE TABLE scratch (id INTEGER, data TEXT)")
            .await
            .unwrap();
        conn.execute_unprepared(
            r#"INSERT INTO scratch (id, data) VALUES (1, '{"release_date":"2026-06-01"}')"#,
        )
        .await
        .unwrap();
        let select = Query::select()
            .expr(Expr::col(Alias::new("id")))
            .from(Alias::new("scratch"))
            .and_where(
                json_text(backend, Expr::col(Alias::new("data")), &["release_date"])
                    .gte("2026-06-01"),
            )
            .to_owned();
        let row = conn
            .query_one(&select)
            .await
            .unwrap_or_else(|err| panic!("{backend:?}: {err}"));
        assert!(row.is_some(), "{backend:?}");
    }
}

#[test]
fn json_text_renders_literal_paths() {
    let render = |backend, path: &[&str]| {
        let q = Query::select()
            .expr(json_text(backend, Expr::col(Alias::new("data")), path))
            .to_owned();
        match backend {
            Backend::Sqlite => q.to_string(sea_orm::sea_query::SqliteQueryBuilder),
            Backend::Postgres => q.to_string(sea_orm::sea_query::PostgresQueryBuilder),
        }
    };
    assert_eq!(
        render(Backend::Sqlite, &["a", "b"]),
        r#"SELECT json_extract("data", '$.a.b')"#
    );
    assert_eq!(
        render(Backend::Postgres, &["a", "b"]),
        r#"SELECT ("data"::jsonb #>> '{a,b}')"#
    );
}

/// SQLite: the main file's size on disk; Postgres: `pg_database_size`.
#[tokio::test]
async fn database_size_reports_the_connected_database() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let size = mydia_db::dialect::database_size(db.db()).await.unwrap();
        if backend == Backend::Sqlite {
            let path = db.url().strip_prefix("sqlite://").unwrap();
            assert_eq!(size, std::fs::metadata(path).unwrap().len(), "{backend:?}");
        }
        assert!(size > 0, "{backend:?}");
    }
}
