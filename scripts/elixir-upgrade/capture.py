#!/usr/bin/env python3
"""Capture the SQL of the Elixir migrations for the Rust upgrade.

Usage: scripts/elixir-upgrade/capture.py [--check]

Upgrades an empty database with the last Elixir release on SQLite and on
PostgreSQL, records what each migration sends and writes
crates/kernel/elixir_upgrade/steps/{sqlite,postgres}.sql. Every step starts with
one header line and runs to the next:

    -- step <version> <name> sql|rust

An `sql` step is followed by its statements, to run as one script. A `rust` step
has none: the migration reads the database or binds values, so what it sends
depends on what it finds. It is `rust` on both backends if it is on either.

--check writes nothing and fails if the committed files differ.

Needs Docker. The container and database helpers are importable.
"""
import argparse
import concurrent.futures
import contextlib
import datetime
import difflib
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import time
import uuid

sys.dont_write_bytecode = True  # no __pycache__ in scripts/

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[1]
STEPS = ROOT / "crates/kernel/elixir_upgrade/steps"
# Under parity/, the one place this branch keeps Elixir.
UPGRADE_EXS = ROOT / "parity/elixir/upgrade.exs"
RELEASE = "0.21.0"
BACKENDS = ("sqlite", "postgres")

# Oban's and ErrorTracker's own migrators. Their reads only look up their own
# schema version, which is fixed at this point, so the reads are dropped and the
# rest is plain SQL.
FIXED_READS = {20251104022339, 20251115195206, 20260730000000}

SECRETS = {"SECRET_KEY_BASE": "s" * 64, "GUARDIAN_SECRET_KEY": "g" * 64}

COMMENTS = re.compile(r"\A(?:\s+|--[^\n]*\n|/\*.*?\*/)*", re.DOTALL)
READ = re.compile(r"(?:SELECT|PRAGMA|WITH)\b", re.IGNORECASE)
TRANSACTION = re.compile(r"(?:begin|commit)\Z", re.IGNORECASE)
LEDGER = re.compile(
    r'(?:CREATE TABLE IF NOT EXISTS|LOCK TABLE|INSERT INTO) "schema_migrations"'
    r'|SELECT s0\."version" FROM "schema_migrations"'
)
# Statements that cannot be replayed as captured. Two migrations write the time
# they run into the SQL text, which must be the time of the replay instead. One
# copies a table whose columns are in another order: with a row in it, Elixir
# failed there on every database older than 0.8. One marks every library as set
# by the environment, also those added in the web interface: the server then hid
# each one the environment does not name, with no way back. A start of the
# server marks the ones it does name.
FROM_ENV = (r"^UPDATE library_paths SET from_env = \w+;?$", "")
INDEXER_COLUMNS = (
    "id, name, type, enabled, priority, base_url, api_key, indexer_ids, categories, "
    "rate_limit, connection_settings, env_name, updated_by_id, inserted_at, updated_at"
)
REWRITES = {
    "sqlite": [
        FROM_ENV,
        (
            r"(INSERT INTO indexer_configs_new) SELECT \*",
            rf"\1 ({INDEXER_COLUMNS}) SELECT {INDEXER_COLUMNS}",
        ),
        (r"('migration_timestamp', )'\d+'", r"\1CAST(strftime('%s', 'now') AS TEXT)"),
        (r"(library_revision_clock .* VALUES \(1, )'[\d-]+'", r"\1date('now')"),
    ],
    "postgres": [
        FROM_ENV,
        (
            r"('migration_timestamp', )'\d+'",
            r"\1floor(extract(epoch FROM now()))::bigint::text",
        ),
        (
            r"(library_revision_clock .* VALUES \(1, )'[\d-]+'",
            r"\1(now() AT TIME ZONE 'UTC')::date",
        ),
    ],
}

def docker(*args, check=True, stdin=None):
    """Runs a docker command, feeding it `stdin`, and returns its stdout."""
    done = subprocess.run(["docker", *args], capture_output=True, text=True, input=stdin)
    if check and done.returncode != 0:
        sys.exit(f"docker {' '.join(args)} failed:\n{done.stdout}{done.stderr}")
    return done.stdout


def unique_name(kind):
    return f"mydia-eu-{kind}-{uuid.uuid4().hex[:8]}"


@contextlib.contextmanager
def network(*options):
    """A private docker network, removed on exit."""
    name = unique_name("net")
    docker("network", "create", *options, name)
    try:
        yield name
    finally:
        docker("network", "rm", name, check=False)


@contextlib.contextmanager
def container(image, *options, command=()):
    """A detached container, removed with its volumes on exit."""
    name = unique_name("db")
    try:
        docker("run", "-d", "--name", name, *options, image, *command)
        yield name
    finally:
        docker("rm", "-f", "-v", name, check=False)


@contextlib.contextmanager
def postgres(net):
    """A ready PostgreSQL server on `net`; yields its container name."""
    options = ["--network", net, "-e", "POSTGRES_PASSWORD=postgres"]
    options += ["-e", "POSTGRES_DB=mydia", "--tmpfs", "/var/lib/postgresql/data"]
    with container("postgres:17", *options) as name:
        wait_for_postgres(name)
        yield name


def wait_for_postgres(name, timeout=60):
    # Over TCP, which the image opens only once its initial setup is over.
    probe = ["docker", "exec", name, "pg_isready", "-h", "127.0.0.1", "-d", "mydia"]
    deadline = time.monotonic() + timeout
    while subprocess.run(probe, capture_output=True).returncode != 0:
        if time.monotonic() > deadline:
            sys.exit(f"PostgreSQL in {name} did not start:\n{docker('logs', name)}")
        time.sleep(0.5)


def release_image(release, backend):
    suffix = "-pg" if backend == "postgres" else ""
    return f"ghcr.io/getmydia/mydia:{release}{suffix}"


def database_env(backend, host=None):
    """What a release needs to reach its database, with `/config` mounted."""
    if backend == "sqlite":
        return {**SECRETS, "DATABASE_PATH": "/config/mydia.db"}
    return {
        **SECRETS,
        "DATABASE_TYPE": "postgres",
        "DATABASE_HOST": host,
        "DATABASE_USER": "postgres",
        "DATABASE_PASSWORD": "postgres",
        "DATABASE_NAME": "mydia",
    }


def run_elixir(release, backend, config, env, net=None):
    """Runs upgrade.exs in a release image, with `config` mounted at /config."""
    shutil.copy(UPGRADE_EXS, config)
    # As the caller, so nothing root-owned is left in `config`.
    name = unique_name("run")
    args = ["run", "--name", name, "--entrypoint", "/app/bin/mydia"]
    args += ["--user", f"{os.getuid()}:{os.getgid()}", "-v", f"{config}:/config"]
    args += ["-e", "RELEASE_TMP=/tmp"]
    if net:
        args += ["--network", net]
    for key, value in env.items():
        args += ["-e", f"{key}={value}"]
    args += [release_image(release, backend)]
    try:
        docker(*args, "eval", 'Code.eval_file("/config/upgrade.exs")')
    finally:
        docker("rm", "-f", "-v", name, check=False)


def capture_statements(backend):
    """Upgrades an empty database and returns the recorded statements."""
    with tempfile.TemporaryDirectory(prefix="mydia-eu-") as config:
        with contextlib.ExitStack() as stack:
            net = host = None
            if backend == "postgres":
                net = stack.enter_context(network())
                host = stack.enter_context(postgres(net))
            env = database_env(backend, host)
            env["ELIXIR_UPGRADE_CAPTURE"] = "/config/capture.jsonl"
            run_elixir(RELEASE, backend, config, env, net)
        lines = pathlib.Path(config, "capture.jsonl").read_text(encoding="utf-8")
    return [json.loads(line) for line in lines.split("\n") if line]


def replayable(backend, statement):
    for pattern, replacement in REWRITES[backend]:
        statement = re.sub(pattern, replacement, statement)
    return statement


def steps_of(backend, statements):
    """`{version: (name, reads or binds, [statement])}`, without bookkeeping."""
    steps = {}
    for entry in statements:
        version, query = entry["version"], entry["query"].strip()
        name, dynamic, kept = steps.get(version, (entry["name"], False, []))
        bare = query[COMMENTS.match(query).end() :]
        if not (TRANSACTION.match(bare) or LEDGER.match(bare)):
            if version in FIXED_READS and READ.match(bare):
                pass
            elif READ.match(bare) or entry["params"]:
                dynamic = True
            elif statement := replayable(backend, query):
                kept.append(statement)
        steps[version] = (name, dynamic, kept)
    return steps


def terminated(statement):
    """The statement ending in one `;`, on its own line if a comment would eat it."""
    body = statement.rstrip().rstrip(";").rstrip()
    separator = "\n" if "--" in body.rsplit("\n", 1)[-1] else ""
    return f"{body}{separator};\n"


def render(steps, rust):
    parts = []
    for version in sorted(steps):
        name, _, statements = steps[version]
        kind = "rust" if version in rust else "sql"
        parts.append(f"-- step {version} {name} {kind}\n")
        if kind == "sql":
            parts.extend(terminated(statement) for statement in statements)
    return "".join(parts)


def capture():
    """One capture of both backends: `{backend: file contents}`."""
    with concurrent.futures.ThreadPoolExecutor(len(BACKENDS)) as pool:
        runs = pool.map(capture_statements, BACKENDS)
        steps = {b: steps_of(b, run) for b, run in zip(BACKENDS, runs)}
    versions = {backend: sorted(found) for backend, found in steps.items()}
    if versions["sqlite"] != versions["postgres"]:
        odd = set(versions["sqlite"]) ^ set(versions["postgres"])
        sys.exit(f"the backends ran different migrations: {sorted(odd)}")
    rust = {v for found in steps.values() for v, step in found.items() if step[1]}
    print(f"captured {len(versions['sqlite'])} steps, {len(rust)} rust")
    files = {backend: render(found, rust) for backend, found in steps.items()}
    # The second capture cannot catch a date, only a time.
    today = datetime.datetime.now(datetime.timezone.utc).date().isoformat()
    for backend, contents in files.items():
        if today in contents:
            sys.exit(f"{backend}: today's date is written into the SQL")
    return files


def differences(old, new, old_name, new_name):
    return "".join(
        difflib.unified_diff(
            old.splitlines(keepends=True),
            new.splitlines(keepends=True),
            old_name,
            new_name,
        )
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--check", action="store_true", help="compare, write nothing")
    check = parser.parse_args().check

    first = capture()
    # A second apart, so a timestamp or an id written into the text shows.
    time.sleep(1)
    second = capture()
    for backend in BACKENDS:
        if first[backend] != second[backend]:
            diff = differences(first[backend], second[backend], "first", "second")
            sys.exit(f"{backend}: two captures differ\n{diff}")

    stale = False
    for backend, contents in first.items():
        path = STEPS / f"{backend}.sql"
        if check:
            committed = path.read_text(encoding="utf-8") if path.exists() else ""
            if committed != contents:
                stale = True
                sys.stdout.write(differences(committed, contents, str(path), "captured"))
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(contents, encoding="utf-8", newline="\n")
            print(f"wrote {path}")
    if stale:
        sys.exit("the captured steps differ from the committed files")
    if check:
        print("up to date")


if __name__ == "__main__":
    main()
