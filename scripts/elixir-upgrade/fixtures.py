#!/usr/bin/env python3
"""Build the databases that prove the Rust upgrade equals Elixir's.

Usage: scripts/elixir-upgrade/fixtures.py [name...] [--check | --expected] [--out DIR]

A name is a release, for both its backends ("0.14.0"), or one fixture
("0.14.0-sqlite", "0.14.0-postgres"). Without names: all of them, or with
--check or --expected all the ones that exist.

Per fixture, in crates/kernel/elixir_upgrade/tests/fixtures/:

    <name>.start.sql.gz      the database a release leaves behind, as SQL text:
                             its own first boot plus the rows of seed.json
    <name>.expected.json.gz  what the last Elixir release makes of it, as
                             written by the crate's `dump` example (but see
                             RELINK)

--check upgrades each existing start again and compares the result with
expected. It does not rebuild start, whose boot creates random ids. --expected
does the same and writes the result, for a change to the dump alone.

seed.json is a list of {"table", "backend"?, "since"?, "until"?, "row"}. A row
is loaded when its table exists, the migration `since` has run and `until` has
not. `backend` limits it to one: 0.21 cannot upgrade every database.
Columns the release lacks are left out, and listed in the output so that a
misspelt one shows.

Needs Docker on Linux (it reaches the containers by address) and cargo.
"""
import argparse
import concurrent.futures
import contextlib
import gzip
import json
import os
import pathlib
import re
import sqlite3
import subprocess
import sys
import tempfile
import time

sys.dont_write_bytecode = True  # no __pycache__ in scripts/

import capture
from capture import docker

SEED = capture.HERE / "seed.json"
FIXTURES = capture.ROOT / "crates/kernel/elixir_upgrade/tests/fixtures"
JOBS = 4

# One release per distinct set of migrations; every other stable release has the
# migrations of one of these. Three stand for the first release with their set,
# whose image does not exist (0.2.2) or does not start (0.4.0, and 0.7.0 on
# PostgreSQL).
RELEASES = """
    0.1.0 0.2.0 0.2.4 0.2.5 0.4.1 0.4.2 0.4.7 0.5.0 0.5.3 0.6.0 0.7.3 0.7.4 0.8.0
    0.9.0 0.10.0 0.11.0 0.12.0 0.13.0 0.13.1 0.13.2 0.14.0 0.15.0 0.16.0 0.17.0
    0.18.0 0.19.0 0.20.0
""".split()
# The first release with a PostgreSQL image.
FIRST_POSTGRES = "0.6.0"
# 0.1.0 has no image: the next release stops at the last migration 0.1.0 had.
WITHOUT_IMAGE = {"0.1.0": ("0.2.0", 20251104211435)}

# The last release is not able to run this migration on a library with
# multi-episode files: it queries columns that later migrations add. The first
# release that has it runs it instead. The migration file is the same, but it
# calls ReleaseParser, which changed a lot in between: if the two ever disagree
# on a seeded name, what the last release's parser says is right.
RELINK = 20260902200320
RELINK_RELEASE = "0.14.0"

# Metrics of the boot itself: hundreds of rows no migration reads.
BOOT_NOISE = ("perf_rollups",)
# What a first boot generates for itself.
SECRET = re.compile(r"password|secret|token|private_key|api_key|encrypted")


def quoted(text):
    return "'" + text.replace("'", "''") + "'"


class Sqlite:
    """A SQLite database file."""

    backend = "sqlite"
    network = None

    def __init__(self, path):
        self.path = path
        self.url = f"sqlite://{path}"
        self.env = {**capture.SECRETS, "DATABASE_PATH": f"/config/{path.name}"}

    def execute(self, sql):
        with contextlib.closing(sqlite3.connect(self.path)) as db:
            db.executescript(sql)
            broken = db.execute("PRAGMA foreign_key_check").fetchall()
        if broken:
            sys.exit(f"{self.path.name}: rows without their parent: {broken}")

    def rows(self, sql):
        with contextlib.closing(sqlite3.connect(self.path)) as db:
            return [[str(value) for value in row] for row in db.execute(sql)]

    def columns(self):
        """`[[table, column, type]]`"""
        return self.rows(
            "SELECT t.name, c.name, c.type FROM sqlite_master t, pragma_table_info(t.name) c"
            " WHERE t.type = 'table' AND t.name NOT LIKE 'sqlite_%'"
        )

    def text(self):
        with contextlib.closing(sqlite3.connect(self.path)) as db:
            return "\n".join(db.iterdump()) + "\n"

    @staticmethod
    def literal(value, _type):
        if isinstance(value, bool):
            return str(int(value))
        if isinstance(value, (dict, list)):
            return quoted(json.dumps(value, separators=(",", ":")))
        return quoted(value) if isinstance(value, str) else json.dumps(value)


class Postgres:
    """A database on the shared PostgreSQL server."""

    backend = "postgres"

    def __init__(self, server, name):
        self.server, self.name, self.network = server.name, name, server.network
        self.url = f"postgres://postgres:postgres@{server.address}:5432/{name}"
        self.env = capture.database_env("postgres", server.name) | {"DATABASE_NAME": name}
        docker("exec", self.server, "createdb", "-U", "postgres", name)

    def psql(self, sql, *options):
        command = ["exec", "-i", self.server, "psql", "-U", "postgres", "-d", self.name]
        command += ["-qAtX", "-v", "ON_ERROR_STOP=1", *options]
        return docker(*command, stdin=sql)

    def execute(self, sql):
        self.psql(sql)

    def rows(self, sql):
        return [line.split("\t") for line in self.psql(sql, "-F", "\t").splitlines()]

    def columns(self):
        return self.rows(
            "SELECT table_name, column_name, udt_name FROM information_schema.columns"
            " WHERE table_schema = 'public'"
        )

    def text(self):
        dump = ["pg_dump", "-U", "postgres", "--inserts", "--no-owner", "--no-privileges"]
        text = docker("exec", self.server, *dump, self.name)
        # psql's own commands, which only psql can run.
        return re.sub(r"(?m)^\\(?:un)?restrict .*\n", "", text)

    @staticmethod
    def literal(value, column_type):
        if isinstance(value, list) and column_type.startswith("_"):
            items = ", ".join(Postgres.literal(v, column_type[1:]) for v in value)
            return f"ARRAY[{items}]::{column_type[1:]}[]"
        if isinstance(value, bool):
            return str(value).lower()
        return Sqlite.literal(value, column_type)


class Server:
    """The PostgreSQL server the fixtures share."""

    def __init__(self, name, network):
        self.name, self.network = name, network
        form = "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}"
        self.address = docker("inspect", "-f", form, name).strip()


@contextlib.contextmanager
def server(needed):
    if not needed:
        yield None
        return
    # No way out: a booting release would call the metadata relay.
    with capture.network("--internal") as net, capture.postgres(net) as name:
        yield Server(name, net)


def boot(release, database, config):
    """Starts the release on an empty database and stops it once it serves."""
    # 0.2.0 fails to start with the group id of `users` (100).
    env = {**database.env, "PUID": os.getuid(), "PGID": 1000}
    options = ["--network", database.network or "none", "--hostname", "mydia"]
    options += ["-v", f"{config}:/config"]
    for key, value in env.items():
        options += ["-e", f"{key}={value}"]
    image = capture.release_image(release, database.backend)
    with capture.container(image, *options) as name:
        deadline = time.monotonic() + 120
        while not is_serving(name):
            if time.monotonic() > deadline or not is_running(name):
                sys.exit(f"{release} did not start:\n{container_logs(name)[-3000:]}")
            time.sleep(0.5)
        # Some defaults are written right after the endpoint starts.
        time.sleep(3)
        # Gracefully, so that SQLite merges its write-ahead log.
        docker("stop", "-t", "60", name)


def is_serving(name):
    # Not a log line: the later releases print none for the endpoint.
    probe = ["docker", "exec", name, "curl", "-fs", "http://localhost:4000/health"]
    return subprocess.run(probe, capture_output=True).returncode == 0


def container_logs(name):
    logs = ["docker", "logs", name]
    return subprocess.run(
        logs, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True
    ).stdout


def is_running(name):
    return docker("inspect", "-f", "{{.State.Running}}", name).strip() == "true"


def clean(database, name):
    """Drops what the boot left that is noise or secret."""
    columns = database.columns()
    tables = {table for table, _, _ in columns}
    sql = [f"DELETE FROM {table};" for table in BOOT_NOISE if table in tables]
    for table, column, _ in columns:
        if not SECRET.search(column):
            continue
        where = f'"{column}" IS NOT NULL'
        if database.rows(f'SELECT 1 FROM "{table}" WHERE {where} LIMIT 1'):
            print(f"{name}: blanked {table}.{column}", flush=True)
            sql.append(f"UPDATE \"{table}\" SET \"{column}\" = 'blanked' WHERE {where};")
    database.execute("\n".join(sql))


def seed(database, name):
    """Loads the rows of seed.json this schema can hold."""
    types = {}
    for table, column, column_type in database.columns():
        types.setdefault(table, {})[column] = column_type
    applied = {int(v) for v, in database.rows("SELECT version FROM schema_migrations")}
    sql, unknown = ["BEGIN;"], set()
    for entry in json.loads(SEED.read_text(encoding="utf-8")):
        table, row = entry["table"], entry["row"]
        if "since" in entry and entry["since"] not in applied:
            continue
        if entry.get("until") in applied:
            continue
        if entry.get("backend", database.backend) != database.backend:
            continue
        if table not in types:
            unknown.add(table)
            continue
        known = [column for column in row if column in types[table]]
        unknown |= {f"{table}.{column}" for column in row if column not in known}
        names = ", ".join(f'"{column}"' for column in known)
        values = ", ".join(database.literal(row[c], types[table][c]) for c in known)
        sql.append(f'INSERT INTO "{table}" ({names}) VALUES ({values});')
    sql.append("COMMIT;")
    database.execute("\n".join(sql))
    if unknown:
        print(f"{name}: not in this release: {', '.join(sorted(unknown))}", flush=True)


def new_database(backend, name, step, config, pg):
    if backend == "sqlite":
        return Sqlite(pathlib.Path(config, f"{step}.db"))
    return Postgres(pg, f"{name}-{step}")


def build_start(release, backend, name, config, pg):
    """The SQL text of the database a release leaves behind."""
    database = new_database(backend, name, "start", config, pg)
    if release in WITHOUT_IMAGE:
        release, last = WITHOUT_IMAGE[release]
        env = {**database.env, "ELIXIR_UPGRADE_TO": last}
        capture.run_elixir(release, backend, config, env, database.network)
    else:
        boot(release, database, config)
    clean(database, name)
    seed(database, name)
    return database.text()


def upgrade(start, release, backend, name, config, pg):
    """The dump of `start` after the last Elixir release upgraded it."""
    database = new_database(backend, name, "upgraded", config, pg)
    database.execute(start)
    # Where the removed music, book and adult tables are archived: the image's
    # own folders are not writable for this user.
    env = {**database.env, "MYDIA_DATA_DIR": "/config"}
    runs = [(capture.RELEASE, "")]
    if RELEASES.index(release) < RELEASES.index(RELINK_RELEASE):
        runs = [(capture.RELEASE, RELINK - 1), (RELINK_RELEASE, RELINK), *runs]
    for runner, last in runs:
        bounded = {**env, "ELIXIR_UPGRADE_TO": last}
        capture.run_elixir(runner, backend, config, bounded, database.network)
    path = pathlib.Path(config, "start.sql")
    path.write_text(start, encoding="utf-8")
    command = ["cargo", "run", "-q", "-p", "mydia-elixir-upgrade", "--example", "dump"]
    done = subprocess.run(
        [*command, "--", path, database.url], cwd=capture.ROOT, capture_output=True, text=True
    )
    if done.returncode != 0:
        sys.exit(f"the dump failed:\n{done.stderr}")
    return done.stdout


def read(path):
    return gzip.decompress(path.read_bytes()).decode()


def write(path, text):
    # Without a time, so that the same text gives the same file.
    path.write_bytes(gzip.compress(text.encode(), 9, mtime=0))


def pretty(dump):
    return json.dumps(json.loads(dump), indent=1, sort_keys=True)


def make(name, out, args, pg):
    """Builds or checks one fixture; returns what is wrong with it."""
    release, backend = name.split("-")
    start_path = out / f"{name}.start.sql.gz"
    expected_path = out / f"{name}.expected.json.gz"
    with tempfile.TemporaryDirectory(prefix="mydia-eu-") as config:
        if args.check:
            dump = upgrade(read(start_path), release, backend, name, config, pg)
            old, new = pretty(read(expected_path)), pretty(dump)
            if old != new:
                return capture.differences(old, new, "committed", "upgraded again")
            print(f"{name}: up to date", flush=True)
            return None
        if args.expected:
            start = read(start_path)
        else:
            start = build_start(release, backend, name, config, pg)
        dump = upgrade(start, release, backend, name, config, pg)
    if not args.expected:
        write(start_path, start)
    write(expected_path, dump)
    size = start_path.stat().st_size + expected_path.stat().st_size
    print(f"{name}: written, {size // 1024} KB", flush=True)
    return None


def attempt(*args):
    try:
        return make(*args)
    except (SystemExit, Exception) as err:  # one failure must not hide the others
        return f"{type(err).__name__}: {err}\n"


def names_of(release):
    names = [f"{release}-sqlite"]
    if RELEASES.index(release) >= RELEASES.index(FIRST_POSTGRES):
        names.append(f"{release}-postgres")
    return names


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("names", nargs="*", metavar="name", help="release or fixture")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true", help="compare, write nothing")
    mode.add_argument("--expected", action="store_true", help="rewrite expected only")
    parser.add_argument("--out", type=pathlib.Path, default=FIXTURES, help="folder")
    args = parser.parse_args()

    known = [name for release in RELEASES for name in names_of(release)]
    if odd := [n for n in args.names if n not in known and n not in RELEASES]:
        parser.error(f"unknown release or fixture: {', '.join(odd)}")
    names = known
    if args.names:
        wanted = set(args.names)
        names = [n for n in known if n in wanted or n.split("-")[0] in wanted]
    elif args.check or args.expected:
        names = [n for n in known if (args.out / f"{n}.start.sql.gz").exists()]
    if not names:
        parser.error(f"no fixtures in {args.out}")

    args.out.mkdir(parents=True, exist_ok=True)
    build = ["cargo", "build", "-q", "-p", "mydia-elixir-upgrade", "--example", "dump"]
    subprocess.run(build, cwd=capture.ROOT, check=True)
    failed = 0
    with (
        server(any(n.endswith("postgres") for n in names)) as pg,
        concurrent.futures.ThreadPoolExecutor(JOBS) as pool,
    ):
        runs = {pool.submit(attempt, n, args.out, args, pg): n for n in names}
        for run in concurrent.futures.as_completed(runs):
            if problem := run.result():
                failed += 1
                print(f"{runs[run]}: FAILED\n{problem}", flush=True)
    if failed:
        sys.exit(f"{failed} of {len(names)} fixtures failed")


if __name__ == "__main__":
    main()
