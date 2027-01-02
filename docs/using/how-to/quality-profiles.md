# Choose Your Quality

Mydia asks a few questions about what you watch on and how much space you have, and turns the answers into a quality profile. The questions are part of the first setup, and you can answer them again at any time under **Admin > Configuration > Quality**.

## Answering the questions

| Question | What it decides |
|----------|-----------------|
| How sharp should the picture be? | 1080p, 4K when available, only 4K, or 720p |
| How much space may a movie take? | The largest file Mydia downloads, for movies and for episodes |
| Is x265 okay? | Whether x265 (HEVC) is preferred, avoided, or neither |
| Can your screens show HDR? | Which HDR formats are preferred. Only asked when you want 4K |
| What do you listen on? | Whether surround or lossless sound is preferred, and the spoken language |
| Should Mydia replace files with better ones? | No, until they are what you asked for, or always |

The last page shows your answers and how many of your files already match them, before anything is saved. Saving creates a profile named **My quality** and makes it the default. Titles you already have follow it too when they use the default profile, so with upgrades on Mydia starts looking for better versions of their files. Titles with a profile of their own keep it, unless you choose otherwise on the last page.

Answering again changes the same profile. If you edited that profile by hand in the meantime, the Quality page says so, because new answers replace your edits.

## Letting your library decide

Once Mydia has analyzed files of at least three titles, the questions start with a suggestion based on what you already have: the usual resolution, file size, video format, HDR and sound. A long show counts as one title, so it does not outvote your movies. Accept it as it is, or change single answers.

The Quality page also shows how much of your library matches your answers, what differs, and some titles to look at. Files that are sharper or bigger than you asked for count as different, but a quality upgrade never replaces them with something lesser. Only a release in a better [audio language](automatic-quality-upgrades.md#replacing-files-in-the-wrong-audio-language) still does.

## Where the recommendations come from

The profile follows the [TRaSH Guides](https://trash-guides.info/), with a few changes for people who only answered six questions:

- **Sizes** come from the guides' size tables, in megabytes per minute, with enough room for a three-hour movie and a 75-minute episode, and a minimum low enough for a seven-minute one.
- **x265 below 4K** is a matter of taste in Mydia. The guides advise against it, because small x265 files are often made from an already compressed source. Choose **No, avoid it** to follow them.
- **Dolby Vision without an HDR10 fallback** is refused unless you say that your screens support Dolby Vision, because other screens show it in green and purple.
- **Never downloaded**: cinema recordings, complete disc images, 3D versions and upscaled releases. Releases from groups known for poor quality come last, unless you chose small files, which is what those groups make.

## Advanced: editing profiles

Everything below is for when the questions are not enough, such as a separate profile for some titles. Open **Admin > Configuration > Quality** and choose **Advanced: quality profiles** at the bottom.

See [Quality Profiles](../reference/quality-profiles.md) for the built-in profiles, preset gallery, and the full set of configurable fields.

### Creating Custom Profiles

1. Navigate to **Admin > Configuration > Quality > Advanced: quality profiles**
2. Click **New**
3. Configure settings
4. Save profile

### Using the Preset Gallery

Instead of building a profile from scratch, click **Browse Presets** on the Quality Profiles page and pick one to import. See [Quality Profiles Reference](../reference/quality-profiles.md#preset-gallery) for the full list of presets.

### Assigning Profiles

Every search resolves a profile through two tiers:

1. **The media item's own profile**, if one is set. This always wins.
2. **The global default profile**, made by the questions above, or chosen at the top of the quality profiles page. It governs every item that has no profile of its own.

Wherever you pick a profile for a media item, the blank choice reads **Use default (name)**. Picking it clears the item's own profile so the item follows the global default, including any later change to that default. Setting a profile on the item instead pins it, and it stops tracking the default.

A fresh install seeds the **Any** profile as the global default, so searches are ranked from the start rather than falling back to raw seeder counts. Changing the default afterwards is never overwritten on restart, and clearing it is respected too.

## Next Steps

- [Automatic quality upgrades](automatic-quality-upgrades.md) - turn on upgrades for a profile and pace the daily sweep
- [Download Clients](connect-download-client.md) - Configure download automation
- [Indexers](connect-indexer.md) - Set up release searching
