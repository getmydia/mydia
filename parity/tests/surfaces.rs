//! Extraction tests against small Elixir/SDL fixtures.

use mydia_parity::surfaces::{config, graphql, integrations, jobs, modules, router, tables};
use mydia_parity::{SourceFile, Surface, SurfaceKind, finish};

fn ids(surfaces: &[Surface]) -> Vec<&str> {
    surfaces.iter().map(|s| s.id.as_str()).collect()
}

fn find<'a>(surfaces: &'a [Surface], id: &str) -> Option<&'a Surface> {
    surfaces.iter().find(|s| s.id == id)
}

fn file(path: &str, text: &str) -> SourceFile {
    SourceFile {
        path: path.to_owned(),
        text: text.to_owned(),
    }
}

#[test]
fn router_resolves_nested_scopes() {
    let out = router::extract("router.ex", include_str!("fixtures/router_nested.ex"));
    assert_eq!(
        ids(&out),
        [
            "route:GET /api/v1/indexers",
            "page:/api/v1/admin/users",
            "page:/",
            "route:GET /media/:id/poster/*path",
        ]
    );
    // Owner hints are the aliased controller / LiveView module, and the
    // multi-line `get` finds its controller on the next line.
    assert_eq!(out[0].owner_hint, "Fixture.Api.IndexerController");
    assert_eq!(out[1].owner_hint, "Fixture.Api.UsersLive.Index");
    assert_eq!(out[3].owner_hint, "Fixture.PosterController");
    assert_eq!(out[0].source, "router.ex:12");
}

#[test]
fn router_handles_forward_and_globs() {
    let out = router::extract("router.ex", include_str!("fixtures/router_forward.ex"));
    assert_eq!(
        ids(&out),
        [
            "route:FORWARD /api/graphql",
            "route:FORWARD /api/graphiql",
            "route:GET /player/*path",
            "route:POST /hls/start",
        ]
    );
    assert_eq!(out[0].owner_hint, "Absinthe.Plug");
}

#[test]
fn sdl_lists_root_and_object_fields() {
    let out = graphql::extract(
        SurfaceKind::Gql,
        "schema.graphql",
        include_str!("fixtures/schema.graphql"),
    )
    .unwrap();
    assert_eq!(
        ids(&out),
        [
            "gql:Query.movies",
            "gql:Movie.id",
            "gql:Movie.title",
            "gql:MovieFilter.title"
        ]
    );
    assert_eq!(
        find(&out, "gql:Movie.id").unwrap().source,
        "schema.graphql:11"
    );
}

#[test]
fn sdl_renames_absinthe_roots_and_prefixes_library_ids() {
    let out = graphql::extract(
        SurfaceKind::LibGql,
        "library.graphql",
        include_str!("fixtures/schema_roots.graphql"),
    )
    .unwrap();
    assert_eq!(ids(&out), ["libgql:Query.node", "libgql:Mutation.login"]);
    assert_eq!(out[0].owner_hint, "RootQueryType");
}

#[test]
fn cron_entries_keep_args() {
    let out = jobs::extract_cron("config.exs", include_str!("fixtures/config.exs")).unwrap();
    assert_eq!(
        ids(&out),
        [
            "cron:* * * * * Mydia.Jobs.PluginScheduler",
            r#"cron:0 * * * * Mydia.Jobs.MovieSearch {"mode":"all_monitored"}"#,
            r#"cron:30 6,12,18 * * * Mydia.Jobs.Refresh {"all":true,"n":3,"scope":"hot"}"#,
        ]
    );
    assert_eq!(out[1].owner_hint, "Mydia.Jobs.MovieSearch");
}

#[test]
fn workers_ignore_comments_and_docs() {
    let files = [
        file("lib/mydia/jobs/real.ex", include_str!("fixtures/worker.ex")),
        file("lib/mydia/store.ex", include_str!("fixtures/not_worker.ex")),
    ];
    let out = jobs::extract_workers(&files);
    assert_eq!(ids(&out), ["job:Fixture.Jobs.Real"]);
    assert_eq!(out[0].source, "lib/mydia/jobs/real.ex:5");
}

#[test]
fn config_fields_are_dotted() {
    let schema = file("schema.ex", include_str!("fixtures/schema.ex"));
    let proxy = file("schema/proxy.ex", include_str!("fixtures/proxy.ex"));
    let out = config::extract(&schema, &[proxy]);
    assert_eq!(
        ids(&out),
        [
            "config:server.port",
            "config:server.host",
            "config:proxy.url",
            "config:proxy.bypass",
            "config:indexers.name",
            "config:indexers.type",
        ]
    );
    assert_eq!(
        find(&out, "config:proxy.url").unwrap().owner_hint,
        "Fixture.Config.Schema.Proxy"
    );
    assert_eq!(
        find(&out, "config:proxy.url").unwrap().source,
        "schema/proxy.ex:5"
    );
}

#[test]
fn table_owner_hint_comes_from_schema_context() {
    let schemas = [
        file(
            "lib/mydia/accounts/api_key.ex",
            include_str!("fixtures/api_key.ex"),
        ),
        // A second schema for the same table must not steal ownership.
        file(
            "lib/mydia/zzz/api_key.ex",
            include_str!("fixtures/api_key.ex"),
        ),
    ];
    let out = tables::extract(
        "baseline.sql",
        include_str!("fixtures/baseline.sql"),
        &schemas,
    );
    assert_eq!(
        ids(&out),
        ["table:users", "table:api_keys", "table:oban_jobs"]
    );
    assert_eq!(find(&out, "table:api_keys").unwrap().owner_hint, "accounts");
    assert_eq!(find(&out, "table:users").unwrap().owner_hint, "");
    assert_eq!(
        find(&out, "table:api_keys").unwrap().source,
        "baseline.sql:3"
    );
}

#[test]
fn integrations_denylist_and_nested_helpers() {
    let dir = "lib/mydia/indexers/adapter/";
    let adapter = "defmodule Mydia.Indexers.Adapter.Jackett do\nend\n";
    let files = [
        file("lib/mydia/indexers/adapter/jackett.ex", adapter),
        file(
            "lib/mydia/indexers/adapter/registry.ex",
            "defmodule R do\nend\n",
        ),
        file(
            "lib/mydia/indexers/adapter/prowlarr/parser.ex",
            "defmodule P do\nend\n",
        ),
    ];
    let deny = ["registry".to_owned(), "prowlarr.parser".to_owned()];
    let out = integrations::extract("indexer", dir, &files, &deny);
    assert_eq!(ids(&out), ["integration:indexer:jackett"]);
    assert_eq!(out[0].owner_hint, "Mydia.Indexers.Adapter.Jackett");
}

#[test]
fn integrations_keep_nested_providers() {
    let dir = "lib/mydia/downloads/client/";
    let files = [
        file(
            "lib/mydia/downloads/client/debrid.ex",
            "defmodule Mydia.Downloads.Client.Debrid do\nend\n",
        ),
        file(
            "lib/mydia/downloads/client/debrid/providers/real_debrid.ex",
            "defmodule Mydia.Downloads.Client.Debrid.Providers.RealDebrid do\nend\n",
        ),
        file(
            "lib/mydia/downloads/client/debrid/fetcher.ex",
            "defmodule F do\nend\n",
        ),
    ];
    // A nested helper nobody denied is listed rather than silently dropped.
    let out = integrations::extract("download_client", dir, &files, &[]);
    assert_eq!(
        ids(&out),
        [
            "integration:download_client:debrid",
            "integration:download_client:debrid.real_debrid",
            "integration:download_client:debrid.fetcher",
        ]
    );
    assert_eq!(
        out[1].owner_hint,
        "Mydia.Downloads.Client.Debrid.Providers.RealDebrid"
    );
}

#[test]
fn tracked_modules_report_defmodule_line() {
    let files = [file(
        "lib/mydia/library/release_parser.ex",
        "# comment\ndefmodule Mydia.Library.ReleaseParser do\nend\n",
    )];
    let out = modules::extract(&files).unwrap();
    assert_eq!(ids(&out), ["module:Mydia.Library.ReleaseParser"]);
    assert_eq!(out[0].source, "lib/mydia/library/release_parser.ex:2");
    assert_eq!(out[0].owner_hint, "Mydia.Library.ReleaseParser");
}

#[test]
fn integrations_stale_deny_entry_is_an_error() {
    let dir = "lib/mydia/indexers/adapter/";
    let files = vec![
        file(
            "lib/mydia/indexers/adapter/jackett.ex",
            "defmodule J do\nend\n",
        ),
        file(
            "lib/mydia/indexers/adapter/registry.ex",
            "defmodule R do\nend\n",
        ),
    ];
    let areas = [("indexer", dir, files)];
    let ok = integrations::extract_all(&areas, &["registry".to_owned()]).unwrap();
    assert_eq!(ids(&ok), ["integration:indexer:jackett"]);
    let err = integrations::extract_all(&areas, &["registry".to_owned(), "gone".to_owned()])
        .unwrap_err()
        .to_string();
    assert!(err.contains("gone"), "{err}");
    assert!(!err.contains("registry"), "{err}");
}

#[test]
fn inventory_is_sorted_and_rejects_duplicate_ids() {
    let a = Surface {
        id: "b".into(),
        kind: SurfaceKind::Table,
        source: "x:1".into(),
        owner_hint: String::new(),
    };
    let b = Surface {
        id: "a".into(),
        ..a.clone()
    };
    let sorted = finish(vec![a.clone(), b]).unwrap();
    assert_eq!(ids(&sorted), ["a", "b"]);
    let err = finish(vec![a.clone(), a]).unwrap_err().to_string();
    assert!(err.contains("duplicate surface ids"), "{err}");
}
