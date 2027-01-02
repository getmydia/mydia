# Custom Formats

Custom formats match release titles with regular expressions and let a quality
profile decide what each match is worth. Use them to prefer a particular audio
dub, favour a release group, or refuse a tag outright.

A format on its own means nothing. It gets meaning when a quality profile
assigns it a score or marks it as rejecting, so the same format can be worth
100 points in one profile and be grounds for refusal in another.

## Where things live

- **Admin > Configuration > Custom Formats** defines formats: their name and their patterns.
- **Admin > Configuration > Quality > Advanced: quality profiles > (a profile)** assigns each format a score or a
  reject flag for that profile only.

## Scoring

Within a resolution tier, a higher total format score wins. Format score is
compared before seeders, file size, and source, and after the item's download
audio language and the profile's resolution preference. A format score never
promotes a 720p release over a 1080p one when the profile prefers 1080p, and
never promotes a dub over a release in the language you download in.

A score is a whole number from -10,000 to 10,000. A negative score pushes a
release down without refusing it.

Scores are only meaningful relative to each other. A format worth 100 simply
outranks one worth 50; the number does not compete with the general quality
score.

A rejecting format drops the release entirely. It never appears as a grab
candidate, in automatic or manual search. When an automatic search rejects every
result, Activity lists each release with its reason, such as
`custom_format: VFQ`.

## Built-in formats

Mydia ships formats for the common French audio tags and for releases that many
people want to avoid. They start unassigned, so they do nothing until you give
them a score. The [quality questions](../using/how-to/quality-profiles.md) always
refuse full discs, 3D and upscaled releases in the profile they make. They
refuse or lower the formats listed after those depending on the answers.

| Format | Matches | Meaning |
|---|---|---|
| VFF | `VFF`, `TRUEFRENCH` | France French dub |
| VF2 | `VF2` | Second French dub, usually a France redub |
| VFI | `VFI` | International French dub, produced in France |
| VFQ | `VFQ`, `VQ` | Quebec French dub |
| MULTI | `MULTI` | Multiple audio tracks |
| VOSTFR | `VOSTFR` | Original audio with French subtitles, not a dub |
| Full disc | `COMPLETE.BLURAY`, `BD50`, other untouched disc video | A whole disc with its menus, which most players cannot open |
| 3D | `3D` after the year, `Half-SBS`, `HOU` | Made for 3D screens |
| Upscaled | `UPSCALED`, AI upscales | A lower resolution enlarged afterwards |
| Dolby Vision without HDR10 | Web releases with `DV` and no HDR10 in the name | Wrong colors on screens without Dolby Vision |
| x265 below 4K | `x265`, `HEVC` without `2160p` | For players that cannot play x265 |
| AV1 | `AV1` | For players that cannot play AV1 |
| Low quality groups | `YIFY`, `YTS` and others | Very small files with visible losses |

Built-in definitions ship with Mydia, so a later release can improve one of
these patterns and you get the fix automatically. If you edit a built-in, your
version wins from then on and later improvements no longer apply to it. Use
**Reset** to go back to the shipped definition.

## Example: prefer France French, refuse Quebec French

In the quality profile you use for French content:

| Format | Score | Reject |
|---|---|---|
| VFF | 100 | no |
| VF2 | 100 | no |
| VFI | 50 | no |
| MULTI | 50 | no |
| VFQ | 0 | **yes** |

Then set **Download Audio** to French on the movie or show page, or
`DOWNLOAD_AUDIO_LANGUAGE=fr` for the whole server. The audio language is compared
before format scores and defaults to the title's original language, so without
this an English film's original-language release beats a French dub at any score.

With this set:

- `Film.2024.VFF.1080p.WEB-DL` scores 100 and is preferred over a
  better-seeded release with no French tag.
- `Film.2024.MULTI.VFF.1080p` scores 150, because both formats match.
- `Film.2024.VFQ.1080p.WEB-DL` is rejected and never grabbed.

## Writing patterns

Patterns are regular expressions matched against the raw release title. They
are always case-insensitive, so do not add an `(?i)` flag.

Wrap tags in `\b` word boundaries. Dots, dashes, spaces and brackets count as
boundaries, so `\bVFF\b` matches `Film.2024.VFF.1080p` and does not match a
release group whose name happens to contain those letters. An underscore does
not count as one: to match `Film_2024_VFF_1080p` too, write
`(?<![a-z0-9])VFF(?![a-z0-9])`.

A format matches when any one of its patterns matches. Put each pattern on its
own line.

The edit dialog has a test box: paste a real release title and see which
patterns match before saving.

### Limits

A pattern must compile, or the format cannot be saved. Patterns are capped at
500 characters and 20 per format. Matching is bounded, so a pattern that would
otherwise backtrack forever is abandoned and treated as a miss rather than
stalling your searches.

## What custom formats do not do

Custom formats apply when deciding what to download. They do not re-evaluate
files already in your library, so a file you already have is never automatically
replaced because of a format score. To replace one, delete it and search again.
