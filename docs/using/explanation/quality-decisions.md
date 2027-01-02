# Why Mydia Picked That Release

The most common complaint about any quality profile system is some version of
"there was a clearly better release right there and it took the other one". This
page explains how Mydia actually decides, which is not quite how it looks from
the outside, and why the answer is usually one of about five specific things.

For the fields you can set and the profiles that ship with Mydia, see the
[quality profiles reference](../reference/quality-profiles.md). For where
selection sits in the wider flow, see
[how a title becomes a file](media-pipeline.md).

## It is not a single score

The natural mental model is that every release gets a number and the biggest
number wins. Mydia does compute a number, and it is not the thing that decides.

Selection is a sort on several keys, compared in order:

1. **Identity.** A release that matches the title, season and episode you
   searched for comes before one that does not.
2. **Preferred audio language.** This is the title's original language unless you
   chose another one, for the server or for the item.
3. **Whether the release's resolution is in your profile's preferred list.** Of
   the listed resolutions, the highest wins.
4. How many of your preferred audio languages the release carries.
5. Custom format score.
6. The numeric score.

Each key only breaks ties left by the ones above it, so the numeric score
decides only among releases that already agree on everything else. A release
whose name says nothing about language counts as being in the original one, so
for most searches every candidate ties on language and resolution is effectively
the first thing compared after identity. When the original language is unknown
and you prefer no other language, keys 2 and 4 are equal for every release.

The resolution key explains most surprises: among releases that tie on identity
and audio language, a release whose resolution is not in your preferred list
cannot outrank one that is, at any score. A release in your language can still
beat one at a preferred resolution without it. Under a 1080p profile, a 2160p remux with a thousand seeders loses
to a mediocre 1080p WEB-DL. That is working as designed. A profile that names
1080p is read as a statement about what you want, not a floor to be exceeded when
something better shows up.

If you want Mydia to consider more than one resolution, the profile has to name
more than one. The order you tick them in does not matter. This is the single most
consequential setting in the application, and it is the first thing to check when
selection surprises you.

## Two passes, and the first one does not know about your profile

There is a funnel before the profile is ever consulted, and it is easy to miss.

When Mydia queries indexers, it pools every result, drops duplicates, ranks what
is left, and keeps roughly the first hundred. That first ranking runs without a
quality profile, so it falls back to an availability-dominated ordering: seeders,
essentially. Only then does the profile-aware ranking run, on the survivors.

For a normal search this changes nothing, because a normal search does not return
a hundred plausible candidates. For a popular title on a well-stocked set of
indexers it can matter: a low-seeded release of exactly the flavour you asked for
can be cut in the first pass and never reach the stage that would have preferred
it. This is a real limitation of the current implementation rather than a
deliberate policy, and it is worth knowing about when a specific release you can
see on a tracker never appears in Mydia's reasoning.

## Hard rejections versus soft penalties

Most of what a profile expresses is a preference, not a rule, and Mydia
deliberately keeps the two categories small and separate.

A **hard rejection** removes a release from consideration entirely. The list is
short on purpose:

- The release is for something else. The title parsed from its name must equal
  the item's title, its original title or one of its alternative titles, ignoring
  case and punctuation, and a movie's year may be off by at most one. A release
  whose relevance score reaches zero goes too. Localised titles that the
  metadata does not list are the usual innocent victims. Manual search still
  lists a mismatched release, below the ones that match, as long as its name
  shares a word with the search.
- The release breaks a limit in the profile: outside the minimum and maximum
  resolution, outside the size range, no HDR when the profile requires it, or a
  release type on the **Exclude** tab such as CAM. Automatic searches and
  upgrades never grab one. Manual search still lists it, at the bottom and
  marked with the limit it breaks.
- A [custom format](../../configuration/custom-formats.md) set to reject matches
  the title.
- The release fails a validity check: an executable or script extension, a
  hashed or numeric-only title, an apparently password-protected archive, or no
  meaningful content in the name.
- The release is on the blocklist, which is where releases go after a download
  built from them fails.
- A Usenet post is younger than the indexer's configured minimum age.
- The title contains a blocked tag. This one is real but is currently almost
  unreachable; see [below](#blocked-tags-are-not-reachable-from-the-interface).
- The release is a torrent with fewer seeders than the configured minimum. This
  is not a profile field but an application-level setting, and it is the one
  most likely to surprise you; see the next section.

Nearly everything else is a **soft penalty**: it pushes a release down the
ranking instead of removing it. An unlisted codec or source, a poor
seeder ratio, and low (but non-zero) seeder counts all work this way,
and those penalties are deliberately capped small enough that they cannot flip a
correct release below an incorrect one. The reasoning is that a search returning
nothing is a worse outcome than a search returning something imperfect. The
profile limits are the exception because they are explicit: you wrote down a
bound, and a narrow one is extremely good at returning nothing.

### Minimum seeders is a filter outside the profile { #minimum-seeders-is-a-filter-and-the-only-one-you-are-likely-to-set }

Minimum seeders is a hard filter too, but it is not part of a quality profile, so
it is worth separating out.

It is applied as a hard filter on the pooled indexer results, before
deduplication and before ranking. A torrent below the threshold is removed, not
demoted. The manual search interface applies the same filter to what it shows
you. Inside the ranker there is *also* a small soft seeder penalty, which is
what leads to the reasonable but wrong assumption that seeders are only ever a
preference.

Two details soften it. The default is zero, so out of the box it filters
nothing, and it only applies to automatic background searches unless you set it
yourself in the manual search interface. And Usenet results, which report no
seeder count at all, are exempt rather than being filtered out wholesale.

#### Setting it

The floor for automatic searches lives in the layered configuration as
`downloads.min_seeders`, so you can set it three ways, in increasing order of
precedence:

- `downloads.min_seeders` in `config.yml`.
- **Admin > System > Settings > Downloads** in the web UI, as *Minimum Seeders
  (automatic search)*. This is the usual way and takes effect without a restart.
- The `AUTO_SEARCH_MIN_SEEDERS` environment variable, which wins over both.

The manual search interface keeps its own separate control, which is only ever
applied to the search you are running at the time.

Something to know before you raise it above zero: a few torrent indexers report
zero seeders when they mean "I could not read the seeder count", not "this
torrent is dead". Cardigann definitions do this when their seeders selector does
not match the site's markup, and Jackett does it for an empty field. Any nonzero
floor discards every result from those indexers that has no parsed seeder count,
which looks a lot like an indexer that quietly stopped working. If you set a
floor, check that your indexers still return results.

The practical warning: this setting can empty a result list for every item at
once, whatever its profile. If you raised it to filter out dead torrents and searches stopped finding
anything, lower it before investigating anything else.

### Identity mismatch is a penalty, not a rejection

The title and year checks above remove a release for a different title. The
season and episode are treated more gently. An episode search that matched a season pack or the wrong episode, or a movie
search that matched something with season and episode markers in its name, is an
**identity mismatch**. You would expect that to be a hard rejection. It is not.

It is a very large negative score adjustment, deliberately sized to exceed the
maximum score any release can otherwise achieve, so that a matching release
always outranks a mismatching one while the mismatching one stays selectable.
The design intent is to fail open: if the parser cannot read a release name at
all, no penalty is applied, so unusual naming conventions are not silently
discarded.

Identity is also the outermost sort key described at the top of this page, so a
mismatching release sorts below every matching one regardless of resolution,
language or custom formats. It is only chosen when nothing that matches
survived the hard removals.

## What the score actually weighs

Among releases the sort keys above leave tied, the score is roughly: a quality component worth
about sixty percent, an availability component derived from seeders (or from
completion and grab count for Usenet), and a small title-relevance bonus. A
release with zero seeders takes a flat multiplier against the whole thing.

The quality component is itself a weighted blend of the profile's preference
lists: resolution and video codec carry the most weight, then audio codec, then
audio channels and source, then file size and HDR.

The important detail is how a preference list scores. Position in the list is
what counts, and the gaps are large. Being first in a list scores far better than
being last, and **not appearing in the list at all scores worse than appearing at
the bottom of it**. An attribute Mydia could not determine from the release name
lands in the middle, better than being explicitly unpreferred.

That last rule catches people out. If your preferred video codecs are `h265` then
`h264`, an h264 release is second-best and scores accordingly. If your preferred
codecs list only `h265`, an h264 release is not merely second-best, it is
unlisted, and it takes a substantially larger hit. Short preference lists are
strong statements.

HDR scores a little differently from the other preference lists, because a file
can legitimately be two formats at once. A Dolby Vision 8.1 file carries a Dolby
Vision layer on top of an HDR10 base, so it offers both `dolby_vision` and
`hdr10` to the list and takes whichever position scores higher. HDR10+ works the
same way, offering `hdr10` alongside `hdr10+`. List only `hdr10` and a Dolby
Vision or HDR10+ file still scores off that entry, at whatever position it
occupies in your list.

A file with no HDR at all lands in the middle of that scale, above a file whose
HDR format you did not list. That ordering is deliberate. If you listed the
formats you want and HLG is not among them, an HLG file is worse for you than a
plain SDR one. It looks like a bug the first time you see it, so it is worth
saying plainly: an absent HDR signal is neutral, the same as an attribute Mydia
could not determine. Carrying an HDR format you did not list counts against you
exactly like an unlisted codec or source. That is the soft preference-list
penalty; the harder `require_hdr` rule is one of the profile limits described
above.

Availability is logarithmic, so seeder counts matter much less than they appear
to. The difference between fifty and five hundred seeders is a handful of points,
comparable to a single codec preference. The one sharp effect is having zero
seeders, which applies a multiplier to the entire score.

### Freeleech

A quality profile's **Freeleech** setting is either *Ignore* (the default) or
*Prefer freeleech*. Private trackers often mark a release as freeleech, meaning
the download does not count against your ratio, or half leech, meaning only half
of it does. With *Prefer freeleech*, a freeleech release gets 10 extra points
and a half-leech one 5, the same size as the title-relevance bonus. A release
with no seeders gets the same zero-seeder cut on these points as on the rest of
its score. That is
enough to choose between comparable releases and not enough to matter against
your resolution preference, which is sorted ahead of the score. A release whose
tracker says nothing about freeleech gets nothing.

Freeleech belongs to the release, not to the file you end up with, so it never
counts toward the upgrade score. A freeleech copy does not make a file "good
enough", and a file is never replaced just to get a freeleech copy of it.

Manual search shows the tracker's terms on each row: `FL` for freeleech, a
percentage such as `50%` when only part of the download counts, `2x up` when
uploads count double, and a lock for a private tracker. Upload bonuses are
shown for your information and do not change the score.

## So why did it take that one?

In rough order of how often each is the real cause:

1. **The better release's resolution was not in your preferred list.** Nothing
   else can produce this outcome as reliably. Check the resolution list first.
2. **It was filtered out.** Either it broke a profile limit (resolution bound,
   size range, required HDR, excluded release type) or it had fewer seeders than
   your minimum. Manual search shows which profile limit a release breaks.
3. **It never survived the first pass.** On a busy title, a low-seeded release
   can be cut before the profile is consulted.
4. **It lost the duplicate collapse.** When the same release comes back from
   several indexers, Mydia keeps the copy with the most seeders and the most
   complete metadata, and discards the rest.
5. **Its codec, source, or audio was unlisted rather than merely second.** See
   above; the penalty for absent is larger than for last.
6. **The title or year did not match.** The parsed title was not one Mydia knows
   for the item, or the year was more than one off.
7. **It was in another audio language.** A release marked as a dub loses to one in
   the original language unless you chose that dub's language.
8. **It was blocked** after a previous attempt at it failed: nobody was sharing
   the torrent, its files were already on the download volume, or the download
   turned out to hold a short extra instead of the film. The search then tries
   the next two releases before giving up. Blocked releases are listed under
   Release Blacklist in the admin area. Unblock one and searches may take it
   again; if it fails the same way, it is blocked again. A dead torrent gets
   another chance after a day. A download client that is down or at its limit, or
   a VPN that is not connected, never blocks a release.
9. **Its old download is still listed.** When you delete the files of a release
   Mydia downloaded before, searches do not take the same release again while
   that download is in the list, even if you unblocked it. They go on to the
   next best one. Clear the old download, or grab the release by hand.

Notice what is not on that list. Indexer priority is not a factor; indexers are
queried concurrently and their priority number does not weight their results.
Blocked tags are not a factor either, because you almost certainly do
not have any set. And "the cutoff was already met" answers a different question
entirely: it decides whether Mydia goes looking for an upgrade at all, rather
than which release wins once it has. See
[how upgrades are decided](#how-upgrades-are-decided).

## Blocked tags are not reachable from the interface

Blocked tags are a real hard rejection: a case-insensitive substring test against
the release title, unanchored, so a short token can match inside a longer word or
a release group name. If you had one set, it would remove releases outright.

You almost certainly do not have one set. There is no field for blocked tags in
the admin interface, no environment variable for them, and no database row that
holds them. The only way in is an argument passed to a search job
programmatically, which is not something an operator does through normal
configuration, and the default is an empty list.

So the mechanism exists and works, and for practical purposes it is not part of
the configuration surface today. It is listed among the hard rejections above for
completeness rather than because it is likely to be your answer. The same is true
of the preferred-tag bonus: implemented, reachable only from job arguments, and
empty in a running instance.

## How upgrades are decided

Mydia does replace a file you already have when a better one turns up. It
deserves its own section here, because the decision is made twice, on two
different kinds of evidence, and everything above this point describes only the
first half.

For which settings to change and what the feature costs you in disk, see
[automatic quality upgrades](../how-to/automatic-quality-upgrades.md). This
section is about why it is shaped this way.

### The upgrade score is not the ranking score

The score described further up this page (quality blended with seeders, a
title-relevance bonus, and a flat multiplier for zero seeders) exists to order
candidates against each other. Upgrades never use it. They use the profile's
quality score on its own: the weighted blend of your resolution, codec, audio,
source, size, and HDR preferences on a 0 to 100 scale, with no availability term
in it at all.

That separation is forced rather than chosen. A file sitting on your disk has no
seeders and no indexer behind it, so any number mixing availability in cannot be
compared against one. The two numbers answer different questions, which is why
"the score" means something different in the two halves of this page.

### First decision: a bounded daily sweep

Once a day Mydia looks for files scoring below their profile's **upgrade cutoff
score** and searches for something better. Files under the profile's **target resolution**
are included whatever they score. Five conditions gate an item into
that sweep, and each of them is a plausible answer to "why is nothing being
upgraded":

- Its profile has upgrades allowed. This is per profile rather than global, and
  most of the built-in profiles ship with it switched off.
- The item is monitored, and for an episode the show is monitored too.
- It is not simply too good: a file above the profile's maximum resolution or
  size scores zero, but replacing it would be a downgrade.
- It has at least one analyzed, untrashed file. An unanalyzed file has no score,
  and is skipped rather than being treated as maximally upgradeable.
- Nothing is already downloading for it, including a season pack that covers it.

The sweep is deliberately slow. It works oldest-checked-first, stamps each item
at the moment it enqueues a search rather than when the search comes back, and
stops once it has spent its budget of indexer searches for the day. Searches
that keep coming back empty back off, in their own namespace so that an upgrade
search and a missing-file search cannot suppress one another.

All of that pacing exists to protect your indexer accounts. Missing-file
searches only ever touch a small and shrinking set of items, but upgrade-eligible
items can be the entire library, and an instance that queries a private tracker
about every file it owns every night is an instance that gets banned.

Movies cost one search each. Episodes are grouped by season first, and a season
where most episodes are below cutoff is searched as a season pack, since one
pack search covers the season for the price of one. Movies and episodes take
turns leading each run, because a library with more below-cutoff movies than the
daily budget would otherwise leave nothing for episodes on every run, forever.

### The candidate comparison neutralises what it cannot see

At this stage a candidate is a release name and a file is a fully analyzed
artifact, so comparing them directly means comparing unequal evidence. Mydia
handles that symmetrically: a dimension the file does not know is blanked on the
candidate too, and a dimension the release name does not mention inherits the
file's value.

Both halves matter. Without the first, a file whose source was never determined
would score the neutral middle while a candidate advertising "BluRay" scored full
marks, handing every candidate a free win. Without the second, a terse but
accurate release name would be punished for what it did not bother to say.

Everything else on this page still governs which surviving candidate gets
grabbed. The upgrade comparison runs after blocklist rejection and before
ranking, so what it lets through is then ordered by the ordinary sort keys
described at the top of this page. A release at a resolution your profile does not list
still cannot win.

### Second decision: the release has to prove it

Nothing is thrown away on the strength of a release name, because release names
lie. The new file is downloaded and imported **alongside** the file it might
replace, and only once it has been analyzed for real is the comparison run
again, this time between two analyzed files scored against the same profile.

A profile's **target resolution** and **preferred sound**, when it has them as
upgrade targets, come before the score in both comparisons: a file that gets
closer to them wins, and one that gets further away loses.

Otherwise both comparisons apply the same **minimum upgrade margin**, deliberately: the
gate that picks a candidate and the gate that accepts the imported file cannot be
allowed to disagree about what counts as better. The difference is the evidence
each one has. The first works from a release name; the second works from a file
that has been measured.

If the measured file clears the margin, the old file is trashed and the activity
feed records both scores along with the per-dimension difference between them. If
it does not, the *new* file is trashed instead and its release is blocklisted, so
the next sweep does not grab the same lying release again.

Season packs are the one exception to that blocklisting. An episode inside a pack
that was already above cutoff is *supposed* to lose this comparison, so
blocklisting the pack would burn a release that legitimately upgraded the rest of
the season.

Neither file is hard-deleted here. The loser is moved to trash and stays
recoverable for the trash retention window.

### An exact tie is not an upgrade

A margin of zero means "any genuine improvement", not "no improvement required".
A release scoring exactly what you already have is never an upgrade at any
margin, and the reason is a loop rather than a preference: it would be grabbed,
the current file trashed, the replacement would score the same, and the item
would be eligible again tomorrow, indefinitely.

### What this changes elsewhere on this page

Two things above read differently now. "The cutoff was already met" is a real
reason for Mydia not to search, since an item at or above its profile's cutoff
score is never swept. And changing a profile from 720p to 1080p does now cause
files you already have to be re-examined, over the following days rather than at
once, provided the profile allows upgrades and those files fall below its
cutoff.

PROPER and REPACK markers are still not scored. A PROPER replaces the release it
corrects only if it happens to score higher on the profile dimensions above,
which is not what the marker is for.

## Custom formats are a separate sort key

Custom formats match release titles with patterns, and a quality profile gives
each match a score or a reject flag. They do not add to the quality score.
Within a resolution tier, the higher total format score wins before seeders,
size and source are compared, and a rejecting format drops the release
outright. See [Custom Formats](../../configuration/custom-formats.md).

## Where to go next

- [Quality profiles reference](../reference/quality-profiles.md) for the fields
  and the built-in profiles.
- [Automatic quality upgrades](../how-to/automatic-quality-upgrades.md) for
  turning upgrades on, pacing the sweep, and what it costs you in disk.
- [How a title becomes a file](media-pipeline.md) for what happens either side
  of selection.
- [Mydia compared to Radarr and Sonarr](vs-radarr-sonarr.md) for the wider
  feature comparison.
