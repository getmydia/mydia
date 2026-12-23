//! The whole text track, extracted a chunk at a time behind playback.
//!
//! Extracting a track in one go reads the whole media file as fast as the disk
//! allows, against the encoder of the same playback. A fill starts at the
//! playhead and rests after each chunk as long as it took, so one fill has the
//! disk half of the time at most. Fills of several tracks can run at once, and
//! the bound does not cover them together. Players poll for the result, and a
//! fill nobody polls for stops; its finished chunks stay for the next request.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use mydia_library::files::PlayableFile;
use uuid::Uuid;

use crate::Subtitles;
use crate::cues::{self, Cue};
use crate::delivery::{EXTRACT_TIMEOUT, cache_path, failure_reason, log_extraction, write_cache};
use crate::error::SubtitlesError;
use crate::format::Fmt;
use crate::offset;
use crate::window::extract_range;

/// Where the full text of a track stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FillState {
    /// The `WebVTT` file of the whole track, offset applied.
    Ready(PathBuf),
    /// Being extracted; ask again soon, which also keeps it going.
    Pending,
    /// The extraction failed; a later request tries again.
    Failed,
}

/// How a fill is paced. Tests shorten these.
#[derive(Debug, Clone, Copy)]
pub struct FillTuning {
    /// Playback time per chunk, in whole seconds.
    pub chunk: Duration,
    /// A fill stops when nobody asked for it this long.
    pub idle: Duration,
    /// A stopped fill's chunks are dropped after this long without a request.
    pub keep: Duration,
    /// How long a failure is answered before a request starts over.
    pub retry_after: Duration,
}

impl Default for FillTuning {
    fn default() -> Self {
        Self {
            chunk: Duration::from_mins(2),
            idle: Duration::from_mins(1),
            keep: Duration::from_mins(10),
            retry_after: Duration::from_mins(1),
        }
    }
}

static FILLS: LazyLock<Fills> = LazyLock::new(Fills::default);
static CHUNKS_EXTRACTED: Mutex<Vec<(Uuid, u32)>> = Mutex::new(Vec::new());

/// The chunks of `file_id` this process ran ffmpeg for, in order, a retry
/// included. Recorded in debug builds only.
#[doc(hidden)]
pub fn chunks_extracted(file_id: Uuid) -> Vec<u32> {
    lock(&CHUNKS_EXTRACTED)
        .iter()
        .filter(|(file, _)| *file == file_id)
        .map(|(_, chunk)| *chunk)
        .collect()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One track of one version of a media file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    file_id: Uuid,
    index: u32,
    mtime: Option<SystemTime>,
    size: u64,
}

impl Key {
    fn cached(&self, offset_ms: i32) -> PathBuf {
        cache_path(
            self.file_id,
            self.index,
            (self.mtime, self.size),
            Fmt::Vtt,
            offset_ms,
        )
    }
}

/// What is known of one track. Locked for moments only, never across an await.
#[derive(Debug)]
struct Progress {
    /// Finished chunks by index, in the file's own time.
    chunks: BTreeMap<u32, Vec<Cue>>,
    /// The division of the track `chunks` belong to: [`Plan::partition`].
    partition: Option<(u64, u32)>,
    last_request: Instant,
    running: bool,
    failed_at: Option<Instant>,
}

#[derive(Debug)]
struct Fill(Mutex<Progress>);

/// The fills under way, stopped or failed. This lock is taken before a fill's
/// own, never after it.
#[derive(Debug, Default)]
struct Fills(Mutex<HashMap<Key, Arc<Fill>>>);

/// What a request found.
#[derive(Debug)]
enum Answer {
    /// Nothing was running: the caller must run this.
    Start(Run),
    Running,
    Failed,
}

impl Fills {
    /// The fills somebody still wants.
    fn current(&self, keep: Duration) -> MutexGuard<'_, HashMap<Key, Arc<Fill>>> {
        let mut fills = lock(&self.0);
        fills.retain(|_, fill| {
            let progress = lock(&fill.0);
            progress.running || progress.last_request.elapsed() < keep
        });
        fills
    }

    /// Notes a request for a fill there already is.
    fn poll(&self, key: &Key, tuning: FillTuning) -> Option<Answer> {
        let fills = self.current(tuning.keep);
        fills.get(key).map(|fill| fill.request(tuning))
    }

    /// Notes a request for `key`, whose track must have been validated.
    fn request(&self, key: Key, tuning: FillTuning) -> Answer {
        let mut fills = self.current(tuning.keep);
        fills
            .entry(key)
            .or_insert_with(|| {
                Arc::new(Fill(Mutex::new(Progress {
                    chunks: BTreeMap::new(),
                    partition: None,
                    last_request: Instant::now(),
                    running: false,
                    failed_at: None,
                })))
            })
            .request(tuning)
    }

    /// Forgets a fill whose file is written, before its running flag is
    /// released: a request sees it running, or finds the file.
    fn finish(&self, key: &Key, run: Run) {
        lock(&self.0).remove(key);
        drop(run);
    }
}

impl Fill {
    /// Whoever is told to start holds the running flag already, so of
    /// concurrent requests one starts a task.
    fn request(self: &Arc<Self>, tuning: FillTuning) -> Answer {
        let mut progress = lock(&self.0);
        progress.last_request = Instant::now();
        if progress.running {
            return Answer::Running;
        }
        if progress
            .failed_at
            .is_some_and(|at| at.elapsed() < tuning.retry_after)
        {
            return Answer::Failed;
        }
        progress.failed_at = None;
        progress.running = true;
        Answer::Start(Run {
            fill: Arc::clone(self),
            stopped: false,
        })
    }
}

/// The one running task of a fill. Dropping it without [`Run::stop_if_idle`]
/// having stopped it marks the fill failed, so a panic does too.
#[derive(Debug)]
struct Run {
    fill: Arc<Fill>,
    stopped: bool,
}

impl Drop for Run {
    fn drop(&mut self) {
        // Once stopped, the flag may be another task's.
        if !self.stopped {
            let mut progress = lock(&self.fill.0);
            progress.running = false;
            progress.failed_at = Some(Instant::now());
        }
    }
}

impl Run {
    /// Stops when the last request is `idle` old. Decided and released under
    /// one lock: a request comes before it and keeps the fill going, or after
    /// it and starts a new task.
    fn stop_if_idle(&mut self, idle: Duration) -> bool {
        let mut progress = lock(&self.fill.0);
        if progress.last_request.elapsed() < idle {
            return false;
        }
        progress.running = false;
        self.stopped = true;
        true
    }

    /// Drops chunks cut for another division of the track. A corrected
    /// duration changes it, and the open-ended last chunk of the old one would
    /// repeat cues of the new one's.
    fn adopt(&self, plan: Plan) {
        let mut progress = lock(&self.fill.0);
        if progress.partition != Some(plan.partition()) {
            progress.chunks.clear();
            progress.partition = Some(plan.partition());
        }
    }

    fn next_chunk(&self, plan: Plan) -> Option<u32> {
        plan.next(&lock(&self.fill.0).chunks)
    }

    fn store(&self, chunk: u32, cues: Vec<Cue>) {
        lock(&self.fill.0).chunks.insert(chunk, cues);
    }

    fn body(&self, offset_ms: i32) -> String {
        body(&lock(&self.fill.0).chunks, i64::from(offset_ms))
    }
}

/// The track of all `chunks`, shifted by `offset_ms`.
fn body(chunks: &BTreeMap<u32, Vec<Cue>>, offset_ms: i64) -> String {
    let mut cues: Vec<Cue> = chunks
        .values()
        .flatten()
        // Left to the shift, a dropped cue would orphan the text after a blank
        // line in it.
        .filter(|cue| cue.end_ms + offset_ms > 0)
        .cloned()
        .collect();
    // Stable, so cues that start together keep the file's order.
    cues.sort_by_key(|cue| cue.start_ms);
    offset::shift(&cues::render(&cues), "vtt", offset_ms)
}

/// The chunks of a track and the one to begin with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Plan {
    chunk_s: u64,
    count: u32,
    first: u32,
}

impl Plan {
    /// `None` when the duration is unknown or makes no sense. `position_ms` is
    /// in the file's own time.
    fn new(duration_s: Option<f64>, position_ms: i64, chunk: Duration) -> Option<Self> {
        let duration = Duration::try_from_secs_f64(duration_s?)
            .ok()
            .filter(|d| !d.is_zero())?;
        let chunk_s = chunk.as_secs().max(1);
        let count = duration
            .as_millis()
            .div_ceil(u128::from(chunk_s) * 1000)
            .max(1);
        let count = u32::try_from(count).unwrap_or(u32::MAX);
        let first = u64::try_from(position_ms).unwrap_or(0) / 1000 / chunk_s;
        Some(Self {
            chunk_s,
            count,
            first: u32::try_from(first).unwrap_or(u32::MAX).min(count - 1),
        })
    }

    /// What decides where each chunk starts and ends.
    fn partition(self) -> (u64, u32) {
        (self.chunk_s, self.count)
    }

    /// The first chunk not `done`, from the first one to the end, then from
    /// the beginning.
    fn next(self, done: &BTreeMap<u32, Vec<Cue>>) -> Option<u32> {
        (self.first..self.count)
            .chain(0..self.first)
            .find(|chunk| !done.contains_key(chunk))
    }

    /// Where `chunk` starts and ends, in seconds. The last one has no end, so
    /// a stored duration that is too short loses nothing.
    fn range(self, chunk: u32) -> (u64, Option<u64>) {
        let from = u64::from(chunk) * self.chunk_s;
        (
            from,
            (chunk + 1 < self.count).then_some(from + self.chunk_s),
        )
    }
}

/// How a task ended other than by failing.
enum Ended {
    Written,
    Idle,
}

/// Runs `extract` for each chunk `run` still misses, resting before the next
/// one as long as the last took. A chunk that fails is tried once more. False
/// when it stopped because nobody asked for the fill in `idle`.
async fn extract_missing<F>(
    run: &mut Run,
    plan: Plan,
    idle: Duration,
    extract: impl Fn(u32) -> F,
) -> Result<bool, String>
where
    F: Future<Output = Result<Vec<Cue>, String>>,
{
    let mut rest = Duration::ZERO;
    let mut retrying = false;
    while let Some(chunk) = run.next_chunk(plan) {
        tokio::time::sleep(rest).await;
        if run.stop_if_idle(idle) {
            return Ok(false);
        }
        let started = tokio::time::Instant::now();
        match extract(chunk).await {
            Ok(cues) => {
                run.store(chunk, cues);
                retrying = false;
            }
            Err(reason) if retrying => return Err(reason),
            Err(reason) => {
                tracing::debug!(chunk, %reason, "subtitle chunk failed, trying once more");
                retrying = true;
            }
        }
        rest = started.elapsed();
    }
    Ok(true)
}

/// The task that extracts what is missing and writes the file.
struct Filler {
    source: Source,
    /// `None` when the duration is unknown: the track is extracted in one go.
    plan: Option<Plan>,
    idle: Duration,
    run: Run,
}

/// The track a [`Filler`] reads.
struct Source {
    service: Subtitles,
    file: PlayableFile,
    key: Key,
}

impl Filler {
    async fn run(mut self) {
        // A fill that ended since the request looked may have written it.
        if self.source.written().await.is_ok_and(|written| written) {
            FILLS.finish(&self.source.key, self.run);
            return;
        }
        let started = Instant::now();
        let ended = match self.plan {
            Some(plan) => self.fill(plan).await,
            None => self.source.extract_whole().await,
        };
        if matches!(ended, Ok(Ended::Idle)) {
            return;
        }
        log_extraction(
            self.source.key.file_id,
            self.source.key.index,
            "fill",
            started.elapsed(),
            self.source.key.size,
            ended.as_ref().err(),
        );
        if ended.is_ok() {
            FILLS.finish(&self.source.key, self.run);
        }
    }

    async fn fill(&mut self, plan: Plan) -> Result<Ended, String> {
        self.run.adopt(plan);
        let source = &self.source;
        let extract = |chunk| source.extract_chunk(plan, chunk);
        if !extract_missing(&mut self.run, plan, self.idle, extract).await? {
            return Ok(Ended::Idle);
        }
        let offset_ms = source.offset_ms().await?;
        let path = source.key.cached(offset_ms);
        write_cache(&path, &self.run.body(offset_ms)).await;
        require_written(&path).await
    }
}

impl Source {
    async fn offset_ms(&self) -> Result<i32, String> {
        self.service
            .offset_ms(self.key.file_id, &self.key.index.to_string())
            .await
            .map_err(failure_reason)
    }

    /// Whether the file for the track's current offset is there.
    async fn written(&self) -> Result<bool, String> {
        Ok(exists(&self.key.cached(self.offset_ms().await?)).await)
    }

    /// The cues that start in `chunk`.
    async fn extract_chunk(&self, plan: Plan, chunk: u32) -> Result<Vec<Cue>, String> {
        // Asked again each time: a presigned URL expires.
        let (input, mtime, size) = self
            .service
            .media_input(&self.file)
            .await
            .map_err(failure_reason)?;
        if (mtime, size) != (self.key.mtime, self.key.size) {
            return Err("the media file was replaced".to_owned());
        }
        // Only tests read it, and it is never emptied.
        if cfg!(debug_assertions) {
            lock(&CHUNKS_EXTRACTED).push((self.key.file_id, chunk));
        }
        let (from_s, to_s) = plan.range(chunk);
        let mut cues = extract_range(&input, self.key.index, from_s, to_s, EXTRACT_TIMEOUT)
            .await
            .map_err(failure_reason)?;
        cues.retain(|cue| {
            let start_s = u64::try_from(cue.start_ms).unwrap_or(0) / 1000;
            start_s >= from_s && to_s.is_none_or(|to| start_s < to)
        });
        Ok(cues)
    }

    async fn extract_whole(&self) -> Result<Ended, String> {
        // Read first: a change meanwhile leaves the file of the old offset,
        // and the next request extracts again for the new one.
        let path = self.key.cached(self.offset_ms().await?);
        self.service
            .deliver(&self.file, &self.key.index.to_string(), Fmt::Vtt)
            .await
            .map_err(failure_reason)?;
        require_written(&path).await
    }
}

async fn exists(path: &Path) -> bool {
    tokio::fs::try_exists(path).await.unwrap_or(false)
}

/// [`write_cache`] only logs a failure.
async fn require_written(path: &Path) -> Result<Ended, String> {
    if exists(path).await {
        Ok(Ended::Written)
    } else {
        Err("the filled track could not be written".to_owned())
    }
}

impl Subtitles {
    /// The whole of embedded text track `index` as `WebVTT`, the track's offset
    /// applied. Without a cached copy it is extracted in the background, from
    /// playback position `start_at_s` onwards and then from the beginning.
    /// Each call keeps that going, so callers poll.
    pub async fn full_vtt(
        &self,
        file: &PlayableFile,
        index: u32,
        start_at_s: u64,
    ) -> Result<FillState, SubtitlesError> {
        self.full_vtt_tuned(file, index, start_at_s, FillTuning::default())
            .await
    }

    /// [`Subtitles::full_vtt`] at a test's pace.
    #[doc(hidden)]
    pub async fn full_vtt_tuned(
        &self,
        file: &PlayableFile,
        index: u32,
        start_at_s: u64,
        tuning: FillTuning,
    ) -> Result<FillState, SubtitlesError> {
        let offset_ms = self.offset_ms(file.id, &index.to_string()).await?;
        let (_, mtime, size) = self.media_input(file).await?;
        let key = Key {
            file_id: file.id,
            index,
            mtime,
            size,
        };
        let cached = key.cached(offset_ms);
        if exists(&cached).await {
            return Ok(FillState::Ready(cached));
        }
        let answer = if let Some(answer) = FILLS.poll(&key, tuning) {
            // Validated when it was first asked for. Without a stored stream
            // list that takes ffprobe, which may fail on a busy disk.
            answer
        } else {
            self.require_text_track(file, index).await?;
            FILLS.request(key, tuning)
        };
        let run = match answer {
            Answer::Start(run) => run,
            Answer::Running => return Ok(FillState::Pending),
            Answer::Failed => return Ok(FillState::Failed),
        };
        let position_ms = i64::try_from(start_at_s.saturating_mul(1000))
            .unwrap_or(i64::MAX)
            .saturating_sub(i64::from(offset_ms));
        let filler = Filler {
            source: Source {
                service: self.clone(),
                file: file.clone(),
                key,
            },
            plan: Plan::new(file.duration, position_ms, tuning.chunk),
            idle: tuning.idle,
            run,
        };
        tokio::spawn(filler.run());
        Ok(FillState::Pending)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_hours(1);

    fn key(index: u32) -> Key {
        Key {
            file_id: Uuid::nil(),
            index,
            mtime: None,
            size: 1,
        }
    }

    fn start(fills: &Fills, key: Key, tuning: FillTuning) -> Run {
        match fills.request(key, tuning) {
            Answer::Start(run) => run,
            other => unreachable!("expected a start, got {other:?}"),
        }
    }

    fn cue(start_ms: i64, text: &str) -> Cue {
        let line = offset::shift("WEBVTT\n\n00:00.000 --> 00:00.500\n", "vtt", start_ms);
        let mut cue = cues::parse(&line).remove(0);
        cue.block = format!("{}\n{text}", cue.block);
        cue
    }

    #[test]
    fn one_of_many_requests_starts() {
        let fills = Fills::default();
        let run = start(&fills, key(1), FillTuning::default());
        for _ in 0..2 {
            let answer = fills.request(key(1), FillTuning::default());
            assert!(matches!(answer, Answer::Running), "{answer:?}");
        }
        drop(run);
    }

    #[test]
    fn a_request_as_the_task_stops_is_never_lost() {
        let fills = Fills::default();
        let tuning = FillTuning::default();
        let mut stopping = start(&fills, key(1), tuning);
        // Before the decision: the task sees it and goes on.
        assert!(!stopping.stop_if_idle(HOUR));
        stopping.store(3, vec![]);
        // After it: a new task starts, and the old one's end does not take the
        // running flag from it.
        assert!(stopping.stop_if_idle(Duration::ZERO));
        let next = start(&fills, key(1), tuning);
        drop(stopping);
        assert!(matches!(fills.request(key(1), tuning), Answer::Running));
        assert_eq!(lock(&next.fill.0).chunks.len(), 1);
    }

    #[tokio::test]
    async fn a_panicked_task_leaves_a_failure_that_can_be_retried() {
        let fills = Fills::default();
        let tuning = FillTuning::default();
        let run = start(&fills, key(1), tuning);
        run.store(3, vec![]);
        let task = tokio::spawn(async move {
            let _run = run;
            panic!("boom");
        });
        assert!(task.await.is_err_and(|e| e.is_panic()));

        assert!(matches!(fills.request(key(1), tuning), Answer::Failed));
        let now = FillTuning {
            retry_after: Duration::ZERO,
            ..tuning
        };
        let again = start(&fills, key(1), now);
        assert_eq!(lock(&again.fill.0).chunks.len(), 1);
    }

    /// Runs `extract_missing` over three chunks: the seconds at which each try
    /// started, with its chunk, and how the run ended. A try of chunk `n`
    /// takes `n + 1` seconds and fails the first time when `flaky`.
    async fn tries(flaky: bool) -> (Vec<(u64, u32)>, Result<bool, String>) {
        let fills = Fills::default();
        let mut run = start(&fills, key(1), FillTuning::default());
        let plan = Plan::new(Some(60.0), 0, Duration::from_secs(20))
            .unwrap_or_else(|| unreachable!("the duration is known"));
        let began = tokio::time::Instant::now();
        let tried = Mutex::new(Vec::new());
        let ended = extract_missing(&mut run, plan, HOUR, |chunk| {
            let first = lock(&tried).iter().all(|(_, tried)| *tried != chunk);
            lock(&tried).push((began.elapsed().as_secs(), chunk));
            async move {
                tokio::time::sleep(Duration::from_secs(u64::from(chunk) + 1)).await;
                if flaky && first {
                    return Err("a passing fault".to_owned());
                }
                Ok(vec![])
            }
        })
        .await;
        assert_eq!(run.next_chunk(plan), None);
        (tried.into_inner().unwrap_or_default(), ended)
    }

    #[tokio::test(start_paused = true)]
    async fn a_chunk_is_followed_by_a_rest_of_its_length() {
        let (tried, ended) = tries(false).await;
        assert_eq!(tried, [(0, 0), (2, 1), (6, 2)]);
        assert_eq!(ended, Ok(true));
    }

    #[tokio::test(start_paused = true)]
    async fn every_chunk_may_fail_once() {
        let (tried, ended) = tries(true).await;
        assert_eq!(tried, [(0, 0), (2, 0), (4, 1), (8, 1), (12, 2), (18, 2)]);
        assert_eq!(ended, Ok(true));
    }

    #[test]
    fn a_poll_creates_nothing() {
        let fills = Fills::default();
        let tuning = FillTuning::default();
        assert!(fills.poll(&key(1), tuning).is_none());
        assert!(lock(&fills.0).is_empty());

        // Two first calls may both find nothing; one of them starts.
        let run = start(&fills, key(1), tuning);
        assert!(matches!(fills.request(key(1), tuning), Answer::Running));
        assert!(matches!(fills.poll(&key(1), tuning), Some(Answer::Running)));
        drop(run);
    }

    #[test]
    fn eviction_spares_a_running_fill() {
        let fills = Fills::default();
        let forget = FillTuning {
            keep: Duration::ZERO,
            ..FillTuning::default()
        };
        let running = start(&fills, key(1), forget);
        let mut stopped = start(&fills, key(2), forget);
        assert!(stopped.stop_if_idle(Duration::ZERO));

        let other = start(&fills, key(3), forget);
        let kept = lock(&fills.0);
        assert!(kept.contains_key(&key(1)));
        assert!(!kept.contains_key(&key(2)));
        drop(kept);
        drop((running, other));
    }

    #[test]
    fn a_finished_fill_is_forgotten() {
        let fills = Fills::default();
        let run = start(&fills, key(1), FillTuning::default());
        fills.finish(&key(1), run);
        assert!(lock(&fills.0).is_empty());
    }

    #[test]
    fn a_plan_covers_the_duration_from_the_position() {
        let chunk = Duration::from_secs(20);
        let first = |ms| Plan::new(Some(300.0), ms, chunk).map(|p| (p.count, p.first));
        assert_eq!(first(0), Some((15, 0)));
        assert_eq!(first(130_000), Some((15, 6)));
        assert_eq!(first(-5_000), Some((15, 0)));
        assert_eq!(first(i64::MAX), Some((15, 14)));

        let longer = Plan::new(Some(300.5), 0, chunk).map(|p| p.count);
        assert_eq!(longer, Some(16));
        for unknown in [None, Some(0.0), Some(-1.0), Some(f64::NAN)] {
            assert_eq!(Plan::new(unknown, 0, chunk), None, "{unknown:?}");
        }
    }

    #[test]
    fn chunks_of_another_duration_are_extracted_again() {
        let fills = Fills::default();
        let run = start(&fills, key(1), FillTuning::default());
        let plan = |duration, ms| {
            Plan::new(Some(duration), ms, Duration::from_mins(2))
                .unwrap_or_else(|| unreachable!("the duration is known"))
        };
        run.adopt(plan(240.0, 130_000));
        run.store(1, vec![cue(250_000, "past the stored end")]);

        // Another position alone keeps them.
        run.adopt(plan(240.0, 0));
        assert_eq!(run.next_chunk(plan(240.0, 130_000)), Some(0));

        // Chunk 2 of the longer plan covers the same cue.
        run.adopt(plan(300.0, 130_000));
        assert_eq!(run.next_chunk(plan(300.0, 130_000)), Some(1));
        drop(run);
    }

    #[test]
    fn only_the_last_chunk_is_open_ended() {
        let plan = Plan::new(Some(50.0), 0, Duration::from_secs(20));
        let ranges = plan.map(|p| [0, 1, 2].map(|chunk| p.range(chunk)));
        assert_eq!(ranges, Some([(0, Some(20)), (20, Some(40)), (40, None)]));
    }

    #[test]
    fn the_body_is_in_start_order_and_keeps_ties() {
        let chunks = BTreeMap::from([
            (1, vec![cue(9_000, "c"), cue(8_000, "a"), cue(8_000, "b")]),
            (0, vec![cue(0, "gone\n\nwith it"), cue(5_000, "first")]),
        ]);
        let texts = |offset_ms| {
            let cues = cues::parse(&body(&chunks, offset_ms));
            let shown = |c: &Cue| (c.start_ms, c.block.lines().skip(1).collect::<String>());
            cues.iter().map(shown).collect::<Vec<_>>()
        };
        let all = |offset: i64| {
            [(5_000, "first"), (8_000, "a"), (8_000, "b"), (9_000, "c")]
                .map(|(ms, text)| (ms + offset, text.to_owned()))
        };
        assert_eq!(texts(0)[1..], all(0));
        assert_eq!(texts(-1_000), all(-1_000));
        assert!(!body(&chunks, -1_000).contains("with it"));
    }
}
