//! Column codecs: rows Elixir wrote read correctly, rows we write match
//! Elixir's on-disk encodings, on every backend.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test helpers: a setup failure must fail the test"
)]

use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
use mydia_db::Backend;
use mydia_db::harness::{TestDb, backends};
use mydia_db::types::{
    DbDate, DbFloat, DbUuid, JsonMap, NaiveSeconds, TextArray, UtcMicros, UtcSeconds,
};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, Set, Statement,
};
use uuid::Uuid;

mod scratch {
    use mydia_db::types::{DbUuid, JsonMap, NaiveSeconds, UtcMicros, UtcSeconds};
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "codec_scratch")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: DbUuid,
        pub at: UtcSeconds,
        pub at_usec: UtcMicros,
        pub naive: NaiveSeconds,
        pub data: JsonMap,
        pub flag: bool,
        pub opt_id: Option<DbUuid>,
        pub opt_at: Option<UtcSeconds>,
        pub opt_data: Option<JsonMap>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

const ID: &str = "b0f2d6e3-12c0-43cf-a867-e0d89dee7e43";
const AT: &str = "2026-08-18T21:01:36Z";
const AT_USEC: &str = "2026-08-18T21:01:36.123456Z";
const NAIVE: &str = "2026-08-18T21:01:36";
const DATA: &str = r#"{"a":1}"#;

const COLUMNS: [&str; 9] = [
    "id", "at", "at_usec", "naive", "data", "flag", "opt_id", "opt_at", "opt_data",
];

fn id() -> DbUuid {
    DbUuid(Uuid::parse_str(ID).unwrap())
}

fn naive_at(micros: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 8, 18)
        .unwrap()
        .and_hms_micro_opt(21, 1, 36, micros)
        .unwrap()
}

fn utc_at(micros: u32) -> DateTime<Utc> {
    Utc.from_utc_datetime(&naive_at(micros))
}

fn expected_model() -> scratch::Model {
    scratch::Model {
        id: id(),
        at: UtcSeconds::new(utc_at(0)),
        at_usec: UtcMicros::new(utc_at(123_456)),
        naive: NaiveSeconds::new(naive_at(0)),
        data: JsonMap(serde_json::json!({"a": 1})),
        flag: true,
        opt_id: None,
        opt_at: None,
        opt_data: None,
    }
}

async fn create_table(db: &TestDb) {
    let sql = match db.db().backend() {
        Backend::Sqlite => {
            "CREATE TABLE codec_scratch (
                id TEXT PRIMARY KEY NOT NULL,
                at TEXT NOT NULL,
                at_usec TEXT NOT NULL,
                naive TEXT NOT NULL,
                data TEXT NOT NULL,
                flag INTEGER NOT NULL,
                opt_id TEXT,
                opt_at TEXT,
                opt_data TEXT
            )"
        }
        Backend::Postgres => {
            "CREATE TABLE codec_scratch (
                id uuid PRIMARY KEY NOT NULL,
                at timestamp(0) NOT NULL,
                at_usec timestamp NOT NULL,
                naive timestamp(0) NOT NULL,
                data jsonb NOT NULL,
                flag boolean NOT NULL,
                opt_id uuid,
                opt_at timestamp(0),
                opt_data jsonb
            )"
        }
    };
    db.db()
        .conn()
        .execute_unprepared(sql)
        .await
        .expect("create scratch table");
}

/// Every column of the single scratch row, read back as text (NULL as `None`).
async fn raw_text_row(db: &TestDb) -> Vec<Option<String>> {
    let conn = db.db().conn();
    let cast = |c: &str| match db.db().backend() {
        Backend::Sqlite => format!("CAST({c} AS TEXT)"),
        Backend::Postgres => format!("{c}::text"),
    };
    let sql = format!("SELECT {} FROM codec_scratch", COLUMNS.map(cast).join(", "));
    let row = conn
        .query_one_raw(Statement::from_string(conn.get_database_backend(), sql))
        .await
        .expect("select raw row")
        .expect("one row");
    (0..COLUMNS.len())
        .map(|i| row.try_get_by_index::<Option<String>>(i).unwrap())
        .collect()
}

async fn insert_elixir_row(db: &TestDb) {
    let flag = match db.db().backend() {
        Backend::Sqlite => "1",
        Backend::Postgres => "true",
    };
    db.db()
        .conn()
        .execute_unprepared(&format!(
            "INSERT INTO codec_scratch (id, at, at_usec, naive, data, flag) \
             VALUES ('{ID}', '{AT}', '{AT_USEC}', '{NAIVE}', '{DATA}', {flag})"
        ))
        .await
        .expect("insert raw elixir row");
}

#[tokio::test]
async fn reads_values_written_in_elixir_format() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        create_table(&db).await;
        insert_elixir_row(&db).await;

        let rows = scratch::Entity::find()
            .all(db.db().conn())
            .await
            .unwrap_or_else(|e| panic!("{backend:?}: read through entity: {e}"));
        assert_eq!(rows, vec![expected_model()], "{backend:?}");
    }
}

#[tokio::test]
async fn writes_values_in_elixir_format() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        create_table(&db).await;

        let mut model = expected_model();
        model.opt_id = Some(id());
        model.opt_at = Some(UtcSeconds::new(utc_at(0)));
        model.opt_data = Some(JsonMap(serde_json::json!({"a": 1})));
        let inserted = scratch::ActiveModel::from(model.clone())
            .reset_all()
            .insert(db.db().conn())
            .await
            .unwrap_or_else(|e| panic!("{backend:?}: insert through entity: {e}"));
        assert_eq!(inserted, model, "{backend:?}: returned model");

        let expected: Vec<Option<String>> = match backend {
            Backend::Sqlite => vec![ID, AT, AT_USEC, NAIVE, DATA, "1", ID, AT, DATA],
            Backend::Postgres => vec![
                ID,
                "2026-08-18 21:01:36",
                "2026-08-18 21:01:36.123456",
                "2026-08-18 21:01:36",
                r#"{"a": 1}"#,
                "true",
                ID,
                "2026-08-18 21:01:36",
                r#"{"a": 1}"#,
            ],
        }
        .into_iter()
        .map(|s| Some(s.to_owned()))
        .collect();
        assert_eq!(raw_text_row(&db).await, expected, "{backend:?}");

        // Clearing the optional columns writes NULLs.
        let mut active: scratch::ActiveModel = inserted.into();
        active.opt_id = Set(None);
        active.opt_at = Set(None);
        active.opt_data = Set(None);
        active
            .update(db.db().conn())
            .await
            .unwrap_or_else(|e| panic!("{backend:?}: update to NULL: {e}"));
        let raw = raw_text_row(&db).await;
        assert_eq!(raw[6..], [None, None, None], "{backend:?}");
    }
}

#[tokio::test]
async fn filters_by_uuid_and_time() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        create_table(&db).await;
        insert_elixir_row(&db).await;
        let conn = db.db().conn();

        let by_id = scratch::Entity::find()
            .filter(scratch::Column::Id.eq(id()))
            .all(conn)
            .await
            .unwrap_or_else(|e| panic!("{backend:?}: filter by id: {e}"));
        assert_eq!(by_id, vec![expected_model()], "{backend:?}: by id");

        let in_list = scratch::Entity::find()
            .filter(scratch::Column::Id.is_in([id(), DbUuid(Uuid::nil())]))
            .all(conn)
            .await
            .unwrap_or_else(|e| panic!("{backend:?}: filter id in list: {e}"));
        assert_eq!(in_list, vec![expected_model()], "{backend:?}: id in list");

        let other = DbUuid(Uuid::parse_str("00000000-0000-4000-8000-000000000000").unwrap());
        let none = scratch::Entity::find()
            .filter(scratch::Column::Id.eq(other))
            .all(conn)
            .await
            .unwrap_or_else(|e| panic!("{backend:?}: filter by other id: {e}"));
        assert!(none.is_empty(), "{backend:?}: other id");

        let earlier = UtcSeconds::new(utc_at(0) - chrono::Duration::seconds(1));
        let after = scratch::Entity::find()
            .filter(scratch::Column::At.gt(earlier))
            .all(conn)
            .await
            .unwrap_or_else(|e| panic!("{backend:?}: filter by time: {e}"));
        assert_eq!(after, vec![expected_model()], "{backend:?}: at > earlier");

        let later = scratch::Entity::find()
            .filter(scratch::Column::At.gt(UtcSeconds::new(utc_at(0))))
            .all(conn)
            .await
            .unwrap_or_else(|e| panic!("{backend:?}: filter by time: {e}"));
        assert!(later.is_empty(), "{backend:?}: at > at");

        let null_opt = scratch::Entity::find()
            .filter(scratch::Column::OptId.is_null())
            .all(conn)
            .await
            .unwrap_or_else(|e| panic!("{backend:?}: filter opt null: {e}"));
        assert_eq!(null_opt.len(), 1, "{backend:?}: opt_id is null");
    }
}

#[tokio::test]
async fn utc_seconds_truncates_subseconds() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        create_table(&db).await;

        let mut model = expected_model();
        model.at = UtcSeconds::new(utc_at(999_000));
        let inserted = scratch::ActiveModel::from(model)
            .reset_all()
            .insert(db.db().conn())
            .await
            .unwrap_or_else(|e| panic!("{backend:?}: insert: {e}"));
        assert_eq!(
            inserted.at,
            UtcSeconds::new(utc_at(0)),
            "{backend:?}: returned"
        );

        let at = raw_text_row(&db).await[1].clone();
        let want = match backend {
            Backend::Sqlite => AT,
            Backend::Postgres => "2026-08-18 21:01:36",
        };
        assert_eq!(at.as_deref(), Some(want), "{backend:?}");
    }
}

/// Values built from more precise input equal what the database returns:
/// the constructors truncate, so Postgres's rounding never comes into play.
#[tokio::test]
async fn sub_precision_input_equals_the_stored_value() {
    // 21:01:36.999999999: rounding would move every column to another value.
    let nanos = utc_at(999_999) + chrono::Duration::nanoseconds(999);
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        create_table(&db).await;

        let model = scratch::Model {
            at: UtcSeconds::new(nanos),
            at_usec: UtcMicros::from(nanos),
            naive: NaiveSeconds::new(nanos.naive_utc()),
            opt_at: Some(UtcSeconds::from(nanos)),
            ..expected_model()
        };
        assert_eq!(model.at.get(), utc_at(0));
        assert_eq!(model.at_usec.get(), utc_at(999_999));
        assert_eq!(model.naive.get(), naive_at(0));

        let inserted = scratch::ActiveModel::from(model.clone())
            .reset_all()
            .insert(db.db().conn())
            .await
            .unwrap_or_else(|e| panic!("{backend:?}: insert: {e}"));
        assert_eq!(inserted, model, "{backend:?}: returned by insert");
        let read = scratch::Entity::find_by_id(id())
            .one(db.db().conn())
            .await
            .unwrap_or_else(|e| panic!("{backend:?}: read: {e}"));
        assert_eq!(read, Some(model), "{backend:?}: read back");
    }
}

mod arrays {
    use mydia_db::types::{DbDate, DbUuid, TextArray, encode_for_backend};
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "codec_scratch_arrays")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: DbUuid,
        pub day: DbDate,
        pub opt_day: Option<DbDate>,
        pub tags: TextArray,
        pub opt_tags: Option<TextArray>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    #[async_trait::async_trait]
    impl ActiveModelBehavior for ActiveModel {
        async fn before_save<C: ConnectionTrait>(
            mut self,
            db: &C,
            _insert: bool,
        ) -> Result<Self, DbErr> {
            encode_for_backend(&mut self.tags, db.get_database_backend());
            encode_for_backend(&mut self.opt_tags, db.get_database_backend());
            Ok(self)
        }
    }
}

const DAY: &str = "2026-08-18";

async fn create_arrays_table(db: &TestDb) {
    let sql = match db.db().backend() {
        Backend::Sqlite => {
            "CREATE TABLE codec_scratch_arrays (
                id TEXT PRIMARY KEY NOT NULL,
                day DATE NOT NULL,
                opt_day DATE,
                tags TEXT DEFAULT ('[]') NOT NULL,
                opt_tags TEXT
            )"
        }
        Backend::Postgres => {
            "CREATE TABLE codec_scratch_arrays (
                id uuid PRIMARY KEY NOT NULL,
                day date NOT NULL,
                opt_day date,
                tags text[] DEFAULT ARRAY[]::text[] NOT NULL,
                opt_tags character varying(255)[]
            )"
        }
    };
    db.db()
        .conn()
        .execute_unprepared(sql)
        .await
        .expect("create arrays scratch table");
}

async fn raw_arrays_row(db: &TestDb) -> Vec<Option<String>> {
    let conn = db.db().conn();
    let sql = match db.db().backend() {
        Backend::Sqlite => "SELECT day, opt_day, tags, opt_tags FROM codec_scratch_arrays",
        Backend::Postgres => {
            "SELECT day::text, opt_day::text, tags::text, opt_tags::text FROM codec_scratch_arrays"
        }
    };
    let row = conn
        .query_one_raw(Statement::from_string(conn.get_database_backend(), sql))
        .await
        .expect("select raw row")
        .expect("one row");
    (0..4)
        .map(|i| row.try_get_by_index::<Option<String>>(i).unwrap())
        .collect()
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

fn day() -> DbDate {
    DbDate(NaiveDate::from_ymd_opt(2026, 8, 18).unwrap())
}

#[tokio::test]
async fn dates_and_arrays_read_elixir_format() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        create_arrays_table(&db).await;
        let (tags, opt_tags) = match backend {
            Backend::Sqlite => (r#"'["a","b c"]'"#, "'[]'"),
            Backend::Postgres => (r#"'{a,"b c"}'"#, "'{}'"),
        };
        db.db()
            .conn()
            .execute_unprepared(&format!(
                "INSERT INTO codec_scratch_arrays (id, day, tags, opt_tags) \
                 VALUES ('{ID}', '{DAY}', {tags}, {opt_tags})"
            ))
            .await
            .expect("insert raw elixir row");

        let rows = arrays::Entity::find()
            .all(db.db().conn())
            .await
            .unwrap_or_else(|e| panic!("{backend:?}: read through entity: {e}"));
        assert_eq!(
            rows,
            vec![arrays::Model {
                id: id(),
                day: day(),
                opt_day: None,
                tags: TextArray::new(strings(&["a", "b c"])),
                opt_tags: Some(TextArray::new(vec![])),
            }],
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn dates_and_arrays_write_elixir_format() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        create_arrays_table(&db).await;

        let model = arrays::Model {
            id: id(),
            day: day(),
            opt_day: Some(day()),
            tags: TextArray::new(strings(&["a", r#"q"\"#])),
            opt_tags: Some(TextArray::new(strings(&["x"]))),
        };
        let inserted = arrays::ActiveModel::from(model.clone())
            .reset_all()
            .insert(db.db().conn())
            .await
            .unwrap_or_else(|e| panic!("{backend:?}: insert through entity: {e}"));
        assert_eq!(inserted, model, "{backend:?}: returned model");

        let expected = match backend {
            Backend::Sqlite => [DAY, DAY, r#"["a","q\"\\"]"#, r#"["x"]"#],
            Backend::Postgres => [DAY, DAY, r#"{a,"q\"\\"}"#, "{x}"],
        };
        let expected: Vec<Option<String>> = expected.map(|s| Some(s.to_owned())).into();
        assert_eq!(raw_arrays_row(&db).await, expected, "{backend:?}");

        // A model read back updates without re-encoding by hand.
        let read = arrays::Entity::find_by_id(id())
            .one(db.db().conn())
            .await
            .unwrap()
            .expect("row");
        let mut active: arrays::ActiveModel = read.into();
        active.tags = Set(TextArray::new(vec![]));
        active.opt_tags = Set(None);
        active.opt_day = Set(None);
        active
            .update(db.db().conn())
            .await
            .unwrap_or_else(|e| panic!("{backend:?}: update: {e}"));
        let empty = match backend {
            Backend::Sqlite => "[]",
            Backend::Postgres => "{}",
        };
        assert_eq!(
            raw_arrays_row(&db).await,
            vec![Some(DAY.to_owned()), None, Some(empty.to_owned()), None],
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn array_write_bypassing_before_save_fails_on_postgres() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        create_arrays_table(&db).await;
        let active = arrays::ActiveModel::from(arrays::Model {
            id: id(),
            day: day(),
            opt_day: None,
            tags: TextArray::new(strings(&["a"])),
            opt_tags: None,
        })
        .reset_all();
        let result = arrays::Entity::insert(active).exec(db.db().conn()).await;
        match backend {
            Backend::Sqlite => {
                result.unwrap_or_else(|e| panic!("sqlite insert: {e}"));
            }
            Backend::Postgres => {
                let err = result.expect_err("JSON bound to text[] must be rejected");
                assert!(err.to_string().contains("malformed array literal"), "{err}");
            }
        }
    }
}

mod floats {
    use mydia_db::types::DbFloat;
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "codec_scratch_floats")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i32,
        pub value: DbFloat,
        pub opt_value: Option<DbFloat>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

async fn create_floats_table(db: &TestDb) {
    let sql = match db.db().backend() {
        // As in the baseline: every float column is NUMERIC on SQLite.
        Backend::Sqlite => {
            "CREATE TABLE codec_scratch_floats \
             (id INTEGER PRIMARY KEY, value NUMERIC NOT NULL, opt_value NUMERIC)"
        }
        Backend::Postgres => {
            "CREATE TABLE codec_scratch_floats \
             (id integer PRIMARY KEY, value double precision NOT NULL, opt_value double precision)"
        }
    };
    db.db()
        .conn()
        .execute_unprepared(sql)
        .await
        .expect("create floats scratch table");
}

#[tokio::test]
async fn floats_read_whole_numbers_stored_as_integer() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        create_floats_table(&db).await;
        db.db()
            .conn()
            .execute_unprepared(
                "INSERT INTO codec_scratch_floats (id, value, opt_value) \
                 VALUES (1, 1.0, 2.5), (2, 3, NULL)",
            )
            .await
            .expect("insert raw rows");
        let rows = floats::Entity::find()
            .all(db.db().conn())
            .await
            .unwrap_or_else(|e| panic!("{backend:?}: read: {e}"));
        assert_eq!(
            rows,
            vec![
                floats::Model {
                    id: 1,
                    value: DbFloat(1.0),
                    opt_value: Some(DbFloat(2.5)),
                },
                floats::Model {
                    id: 2,
                    value: DbFloat(3.0),
                    opt_value: None,
                },
            ],
            "{backend:?}"
        );

        let model = floats::Model {
            id: 3,
            value: DbFloat(4.0),
            opt_value: Some(DbFloat(0.25)),
        };
        let inserted = floats::ActiveModel::from(model.clone())
            .reset_all()
            .insert(db.db().conn())
            .await
            .unwrap_or_else(|e| panic!("{backend:?}: insert: {e}"));
        assert_eq!(inserted, model, "{backend:?}");
        let above = floats::Entity::find()
            .filter(floats::Column::Value.gt(DbFloat(2.0)))
            .all(db.db().conn())
            .await
            .unwrap_or_else(|e| panic!("{backend:?}: filter: {e}"));
        assert_eq!(above.len(), 2, "{backend:?}");
    }
}
