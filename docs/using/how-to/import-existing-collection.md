# Importing an Existing Collection

If you already have media files organized on disk, Mydia can bring them into a library, without searching for or downloading anything. If you want media you do not have yet, see [Adding Media](add-media.md) instead.

## Import Existing Media

There are two ways to import files that are already in a library directory:

- **The Import page** scans a library when you ask and lets you review the
  matches. It works for every library. See [The Import Page](#the-import-page).
- **Auto Import**, an option on each library, lets ordinary library scans import
  new files on their own. Turn it on under **Admin > Configuration > Library**,
  then press **Re-scan** on the Movies or TV Shows page, or wait for a scheduled
  scan if you have enabled one. It is off by default, and cannot be turned on for a
  library declared by environment variables or `config.yml`.

### File Naming

For best results, use standard naming conventions:

**Movies:**
```
Movie Title (Year)/Movie Title (Year).mkv
```

**TV Shows:**
```
Show Title (Year)/Season 01/Show Title - S01E01 - Episode Title.mkv
```

## The Import Page

For bulk imports, use **Import** in the sidebar. It scans a library you have
already configured; you do not browse to a folder from inside it.

1. Click **Import Files** on the dashboard, or go to **Import** in the sidebar
2. Pick the library you want to bring in from the tabs at the top
3. Click **Start scan**
4. Once the scan finishes, review the matches below it, correcting any Mydia
   got wrong, then accept them

If the library you want is not on the list, add it first. See
[Managing Libraries](manage-libraries.md).

The [Import Your First Movie](../tutorials/first-library-import.md) tutorial walks
through the same page with a single file, if you would rather see it once before
running it against a whole collection.

### Automatic Import

The **Automatically import confident matches in this run** checkbox on the scan
form controls what a scan does with a high-confidence match:

- **Checked** (the default): the scan matches and imports confident results on
  its own, leaving only uncertain or unmatched files for you to review. When it
  finishes, **Imported automatically** on the same page shows how many files it
  added and to which movies and shows. **Clear** removes this summary along with
  the scan results, and the next scan replaces it.
- **Unchecked**: the scan discovers and matches files but leaves every result,
  confident or not, for you to review and accept by hand.

A library's **Auto Import** option (see
[Managing Libraries](manage-libraries.md)) makes the same choice for ordinary
library scans, scheduled or manual: off, a scan only maintains files Mydia
already knows about; on, it also discovers new files and imports confident
matches.

### Reviewing Results

Below the scan controls, results are grouped by folder and filtered into
**Ready**, **Needs attention**, and **No match** chips, plus an **Ignored**
chip for anything you have dismissed. Dismissing a result is durable: it
survives later scans of the same library, and survives **Clear** too.

**Queued** holds the groups with work already under way: an import you
accepted, a re-match you asked for, or files you chose to delete. None of these
happens on the spot: each hands the work to a background job, so you can close
the page and it carries on without you. Groups leave Queued as they finish. A group whose work could not
be completed returns to the main list with a short note explaining why, most
often because its files match more than one title or because no provider
recognised them.

**Delete files** removes files from disk for good. Expand a group and use the
trash button on a single file, or select groups and choose **Delete files** to
remove everything in them; the confirmation shows how many files that is before
anything happens. This is useful for files that land here because the episode
they belonged to was removed. There is no trash and no undo. A file the library
has picked up in the meantime is left alone, and a file that could not be
removed, on a read-only share for example, returns to the list with a note
saying why.

**Clear** removes unresolved scan results and finished scan history for the
selected library so the next scan starts fresh, but it never removes a result
you have already dismissed: that decision stays exactly as you left it.

## Next Steps

- [Managing Libraries](manage-libraries.md) - Configure automatic and manual scanning
- [Adding Media](add-media.md) - Search for and download new media
