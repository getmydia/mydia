# Managing Libraries

Libraries are the core of Mydia's media organization system. Each library represents a collection of media files in a specific directory.

See [Library Types](../reference/library-types.md) for the full list of supported types and their capabilities.

## Creating Libraries

### Via Environment Variables

Configure libraries at container startup. `MOVIES_PATH` and `TV_PATH` each create a default library automatically; use the numbered `LIBRARY_PATH_<N>_*` variables to add more:

```bash
# Default libraries
MOVIES_PATH=/media/library/movies
TV_PATH=/media/library/tv

# Additional libraries using numbered variables
LIBRARY_PATH_1_PATH=/media/documentaries
LIBRARY_PATH_1_TYPE=movies

LIBRARY_PATH_2_PATH=/media/anime
LIBRARY_PATH_2_TYPE=mixed
```

### Via Admin UI

1. Navigate to **Admin > Configuration > Library**
2. Click **New** in the Library Paths panel
3. Fill in the form:
   - **Name** is optional and defaults to the folder name
   - **Path** (required) is the path inside the container
   - **Type** (required) is Movies, TV Shows, or Mixed
   - **Monitored** controls whether scan-all includes this library
   - **Automatic scanning** picks a scan schedule, or Off
   - **TV Metadata Source** appears for TV Shows and Mixed libraries only
   - **Auto Import**, **Auto Organize**, **Write NFO Files** and **Auto Rename** toggles
4. Click **Add Library**

There is no per-library quality profile field in this form.

Libraries declared by environment variables or `config.yml` are listed here too,
but they are read-only: you cannot edit or delete them in the interface.

## Library Scanning

Scanning checks the files Mydia already knows about. In a library with **Auto
Import** on, it also discovers media files that Mydia did not add itself, such as
files you copied into a library folder by hand, and imports confident matches.
With Auto Import off (the default, and what a library first declared by environment
variables or `config.yml` gets; a library that already had it on keeps it on), use the
[Import page](import-existing-collection.md#the-import-page) for new files. Files that arrive through the download and import
pipeline are added automatically and do not need a scan.

Scanning is manual by default. You can enable automatic scanning per library.

### Automatic Scanning

Set **Automatic scanning** on a library to have Mydia rescan that folder on a schedule.
Choose from six presets: Off (manual only, the default), every 15 minutes (the
shortest supported interval), every hour, every 6 hours, every 12 hours, or daily.
There is no free-form interval entry.

Scheduled scans are spread out by a random delay of up to 30 minutes so that many
self-hosted instances do not all contact the metadata service at once. Manual scans
start immediately.

You can also set this with the `LIBRARY_PATH_<N>_SCAN_INTERVAL` environment variable,
in seconds. The minimum is 900, and a lower value is raised to it. A new library
without it is scanned manually only. Removing it later does not clear the interval an
existing library already has.

### Manual Scanning

Trigger a scan at any time with **Re-scan** on the Movies or TV Shows page. It scans
every monitored library, whether or not automatic scanning is enabled.

### Monitored

**Monitored** controls whether a library is included when you trigger a scan of all
libraries. It does not by itself enable automatic scanning, but a library must also
be Monitored for its automatic scanning schedule to run. Unmonitoring a library
pauses both its inclusion in scan-all and any automatic schedule you have set for it.

## Changing Many Titles at Once

On the Movies and TV Shows pages, click **Select**, or the check that appears when
you point at a poster. Click titles to add them, hold **Shift** and click to take
every title in between, or use **Select all** for everything that matches the
filters. The toolbar can then search for, monitor, unmonitor or edit the selection,
or add it to a collection. Its **More actions** menu refreshes metadata,
re-classifies, moves to another library and deletes.

A metadata refresh runs in the background. Titles without a TMDB or TVDB match are
skipped. If some titles cannot be deleted, they stay selected so you can try again.

A manual collection you own has the same **Select** button, to remove several
titles from it together.

## Path Management

Mydia uses **relative path storage** for media files:

- **Flexible Relocation** - Change a library's root path in the interface without breaking file references
- **Path Independence** - Database records are portable
- **Automatic Migration** - Paths convert automatically on upgrade

## Changing Library Paths

**Via Environment Variables:**

```bash
MOVIES_PATH=/new/path/movies
TV_PATH=/new/path/tv
```

Mydia treats a changed path as a new library: after the restart it adds one at
the new path and disables the one at the old path. The files at the new path are
not linked to your titles until you bring them in on the
[Import page](import-existing-collection.md#the-import-page). To move a folder and
keep its files linked, use a library managed in the interface.

**Via Admin UI:**

1. Navigate to **Admin > Configuration > Library**
2. Edit the library and change its **Path**
3. Save

Mydia refuses to save a path that does not exist inside the container, is not a
directory or cannot be read. When you change the path of a library that already
has files, it also checks a few of them at the new location and refuses the change
if they are not there, so move the files first. It does not check that the
directory is writable.

See
[Configuration Reference](../reference/configuration.md) for the precedence
order, and [Why Configuration Is Layered](../explanation/configuration-model.md)
for the reasoning behind it.

## Next Steps

- [Importing an Existing Collection](import-existing-collection.md) - Bring files you already have into a library via scanning
- [Adding Media](add-media.md) - Search for and download new media
- [Quality Profiles](quality-profiles.md) - Configure download quality
