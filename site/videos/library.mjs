// Builds what the recordings show: a server binary, media files with real
// titles, and three snapshots of the server's data (empty, imported, calendar).
import { appendFileSync, chmodSync, copyFileSync, existsSync, linkSync, mkdirSync, readdirSync, rmSync, truncateSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { ACCOUNT, LIBRARY, pool, run, sleep, startServer, work } from "./lib.mjs";

const IMAGE = "https://ghcr.io/v2/getmydia/mydia";

/** The server binary of the `tag` image, with the web UI and player embedded. */
export async function fetchBinary(tag) {
  if (process.platform !== "linux") {
    throw new Error("The image's binary only runs on Linux: pass your own build with --server <path>.");
  }
  const token = JSON.parse(
    await run("curl", ["-fsS", "https://ghcr.io/token?service=ghcr.io&scope=repository:getmydia/mydia:pull"]),
  ).token;
  const get = async (path) =>
    JSON.parse(
      await run("curl", [
        "-fsSL", "-H", `Authorization: Bearer ${token}`,
        "-H", "Accept: application/vnd.oci.image.index.v1+json, application/vnd.oci.image.manifest.v1+json",
        IMAGE + path,
      ]),
    );
  const arch = process.arch === "arm64" ? "arm64" : "amd64";
  const index = await get(`/manifests/${tag}`);
  const entry = index.manifests.find((m) => m.platform.architecture === arch);
  const file = work.path("bin", `mydia-${entry.digest.slice(7, 19)}`);
  if (!existsSync(file)) {
    const manifest = await get(`/manifests/${entry.digest}`);
    const config = await get(`/blobs/${manifest.config.digest}`);
    const layers = config.history.filter((step) => !step.empty_layer);
    const at = layers.findIndex((step) => step.created_by.includes("/out/mydia /app/bin/mydia"));
    if (at < 0) {
      throw new Error("The image has no layer with the server binary; pass --server <path>.");
    }
    const layer = work.path("bin", "layer.tar.gz");
    mkdirSync(work.path("bin", "layer"), { recursive: true });
    await run("curl", ["-fsSL", "-H", `Authorization: Bearer ${token}`, "-o", layer, `${IMAGE}/blobs/${manifest.layers[at].digest}`]);
    await run("tar", ["-xzf", layer, "-C", work.path("bin", "layer"), "app/bin/mydia"]);
    copyFileSync(work.path("bin", "layer", "app/bin/mydia"), file);
    chmodSync(file, 0o755);
    rmSync(work.path("bin", "layer"), { recursive: true });
    rmSync(layer);
  }
  return file;
}

// A size that depends only on the file's place in the list, in GiB.
const size = (index, low, high) => low + ((index * 0.618) % 1) * (high - low);

/** Blank videos of the right length, padded with a hole to a believable size. */
async function makeMedia() {
  const files = [];
  LIBRARY.movies.forEach(([name, minutes], i) => {
    files.push({ path: work.path("media/movies", name, `${name} 1080p.mkv`), minutes, gib: size(i, 1.6, 3.2) });
  });
  for (const [name, seasons, minutes] of LIBRARY.shows) {
    seasons.forEach((episodes, s) => {
      for (let e = 1; e <= episodes; e++) {
        const season = String(s + 1).padStart(2, "0");
        const file = `${name.slice(0, -7)} S${season}E${String(e).padStart(2, "0")} 1080p.mkv`;
        files.push({ path: work.path("media/tv", name, `Season ${season}`, file), minutes, gib: size(files.length, 0.25, 0.5) });
      }
    });
  }
  const missing = files.filter((file) => !existsSync(file.path));
  if (missing.length > 0) {
    mkdirSync(work.path("seed"), { recursive: true });
    const base = work.path("seed/base.mkv");
    await run("ffmpeg", ["-v", "error", "-y", "-f", "lavfi", "-i", "color=c=0x101820:s=1920x1080:r=1", "-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo", "-t", "600", "-c:v", "libx264", "-preset", "ultrafast", "-g", "60", "-c:a", "aac", "-b:a", "32k", base]);
    const seed = (minutes) => work.path("seed", `${minutes}.mkv`);
    await pool(4, [...new Set(missing.map((f) => f.minutes))].map((minutes) => () =>
      run("ffmpeg", ["-v", "error", "-y", "-stream_loop", "-1", "-i", base, "-t", String(minutes * 60), "-c", "copy", seed(minutes)])));
    missing.forEach(({ path, minutes, gib }, i) => {
      mkdirSync(dirname(path), { recursive: true });
      copyFileSync(seed(minutes), path);
      appendFileSync(path, `${path}${i}`); // no two files are duplicates
      truncateSync(path, Math.round(gib * 2 ** 30));
    });
    rmSync(work.path("seed"), { recursive: true });
  }
  const { name, url } = LIBRARY.playable;
  const film = work.path("media/movies", name, `${name} 1080p.mkv`);
  if (!existsSync(film)) {
    const zip = work.path("film.zip");
    await run("curl", ["-fsSL", "-o", zip, url]);
    await run("unzip", ["-oq", zip, "-d", work.path("film")]);
    const found = readdirSync(work.path("film"), { recursive: true }).find((f) => f.endsWith(".mkv"));
    mkdirSync(dirname(film), { recursive: true });
    linkSync(work.path("film", found), film);
    rmSync(work.path("film"), { recursive: true });
    rmSync(zip);
  }
}

async function until(what, seconds, check) {
  for (let i = 0; i < seconds; i++) {
    const value = await check();
    if (value) {
      return value;
    }
    await sleep(1000);
  }
  throw new Error(`Timed out: ${what}`);
}

const titles = async (server, type) =>
  Object.fromEntries((await server.api(`/library/items?type=${type}&per_page=100`)).rows.map((r) => [r.title, r]));

function episodeId(node, season, episode) {
  if (node === null || typeof node !== "object") {
    return undefined;
  }
  if (node.season_number === season && node.episode_number === episode && node.id) {
    return node.id;
  }
  for (const child of Object.values(node)) {
    const id = episodeId(child, season, episode);
    if (id) {
      return id;
    }
  }
}

async function makeSnapshots(binary) {
  // Empty: a signed-in admin with two libraries, nothing imported yet.
  let server = await startServer(binary, "library");
  await server.api("/accounts/setup", { ...ACCOUNT, password_mode: "custom" });
  await server.signIn();
  for (const preference of [{ onboarding: "done" }, { player_banner_dismissed: true }, { setup_checklist_dismissed: true }, { theme: "dark" }]) {
    await server.api("/accounts/me/preferences", preference, "PATCH");
  }
  for (const [type, folder, name] of [["movies", "movies", "Movies"], ["series", "tv", "TV Shows"]]) {
    await server.api("/settings/library-paths", { path: work.path("media", folder), type, name, monitored: true, auto_import: true });
  }
  await server.stop("empty");

  // Imported: the whole library, with some of it half watched.
  server = await startServer(binary, "library", "empty");
  const paths = await server.api("/settings/library-paths");
  for (const path of paths) {
    await server.api("/library/import/runs", { library_path_id: path.id, auto_import: true });
  }
  for (const path of paths) {
    const last = await until("the import", 300, async () => {
      const result = await server.api(`/library/import/runs/last?library_path_id=${path.id}`);
      return result?.status === "running" ? null : result;
    });
    if (last.files_linked < last.files_discovered) {
      throw new Error(`${path.name}: only ${last.files_linked} of ${last.files_discovered} files matched a title`);
    }
  }
  const movies = await titles(server, "movie");
  const shows = await titles(server, "tv_show");
  const named = (list, title) => {
    if (!list[title]) {
      throw new Error(`"${title}" is not in the library; it has ${Object.keys(list).join(", ")}`);
    }
    return list[title].id;
  };
  for (const entry of LIBRARY.progress.filter((e) => e.minutes)) {
    const id = entry.movie
      ? `movie/${named(movies, entry.movie)}`
      : `episode/${episodeId(await server.api(`/media/${named(shows, entry.show)}`), entry.season, entry.episode)}`;
    await server.api(`/playback/${id}`, { position_seconds: Math.round(entry.minutes * 60 * entry.at), duration_seconds: Math.round(entry.minutes * 60) });
    await sleep(1100); // "last watched" has a resolution of one second
  }
  await savePosters([...Object.values(movies), ...Object.values(shows)]);
  writeFileSync(work.path("ids.json"), JSON.stringify(Object.fromEntries(Object.entries(shows).map(([t, r]) => [t, r.id]))));
  await sleep(5000);
  await server.stop("imported");

  // Calendar: the same, plus shows that are on air now.
  server = await startServer(binary, "library", "imported");
  for (const id of LIBRARY.calendar.shows) {
    await server.api("/library/add/tv-show", { tmdb_id: id, season_monitoring: "future" });
  }
  const day = (offset) => new Date(Date.now() + offset * 86_400_000).toISOString().slice(0, 10);
  const calendar = async () => {
    const list = await server.api(`/library/calendar?from=${day(0)}&to=${day(27)}&monitored=true`);
    return Array.isArray(list) ? list : Object.values(list).find(Array.isArray);
  };
  await sleep(45_000); // the episode lists arrive in background jobs
  const upcoming = (await calendar()).length;
  if (upcoming < 6) {
    console.warn(`! Only ${upcoming} episodes air in the next four weeks: update "calendar" in library.json, then run "library" again.`);
  }
  await server.stop("calendar");
}

async function savePosters(rows) {
  const dir = work.path("posters");
  rmSync(dir, { recursive: true, force: true });
  mkdirSync(dir, { recursive: true });
  await pool(6, rows.map((row, i) => async () => {
    const url = row.poster_path.startsWith("http") ? row.poster_path : `https://image.tmdb.org/t/p/w500${row.poster_path}`;
    const file = `${dir}/${String(i).padStart(2, "0")}`;
    await run("curl", ["-fsSL", "-o", `${file}.orig`, url]);
    await run("ffmpeg", ["-v", "error", "-y", "-i", `${file}.orig`, "-vf", "scale=340:510:force_original_aspect_ratio=increase,crop=340:510", "-q:v", "3", `${file}.jpg`]);
    rmSync(`${file}.orig`);
  }));
}

/** Builds everything; the file `library-ready` says that it is complete. */
export async function buildLibrary(binary) {
  rmSync(work.path("library-ready"), { force: true });
  await makeMedia();
  await makeSnapshots(binary);
  writeFileSync(work.path("library-ready"), "");
}
