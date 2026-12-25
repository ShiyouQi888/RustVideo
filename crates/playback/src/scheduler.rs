//! Prioritised background frame fetching and playback prefetch.
//!
//! A small pool of worker threads pulls
//! jobs: the frame due now first, then the frames playback will need next, then whatever the
//! caller queued at a lower priority. Results land in a byte-budgeted cache keyed by
//! [`FrameKey`], so a consumer shows the exact frame when ready or the nearest frame it already
//! has — playback never blocks on the decoder and never flashes an empty frame.
//!
//! Unlike upstream this crate stops at decoded frames: a job asks a
//! [`rv_media::MediaSource`] for a [`VideoFrame`] and caches it. Compositing and GPU upload
//! belong to the caller.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use rv_frame::VideoFrame;
use rv_media::cancel::Context;
use rv_media::{FrameRequest, SharedSource};
use rv_time::{FrameRate, Tick};
use web_time::Instant;

/// Frames that must be ready before the playback clock starts, or after a timeout. Starting the
/// clock sooner means the first frames are due before any decoder had a chance to produce them
/// (a seek decodes from the previous sync sample).
pub const PREROLL_FRAMES: i64 = 6;
/// Seconds after Play at which the clock starts even if the preroll frames are not ready.
pub const PREROLL_TIMEOUT_S: f64 = 0.5;
/// How many frames ahead of the playhead are queued for normal / fast playback.
pub fn prefetch_depth(speed: f64) -> i64 {
    if speed.abs() > 1.5 { 24 } else { 14 }
}
/// Jobs at this priority or above are background work (their decoders are small and not kept).
pub const BACKGROUND_PRIO: u32 = 40;

/// Which frames playback asks for given the per-frame fetch cost, frame rate and worker count:
/// `(lead, stride)`. While workers keep up, every frame from the playhead on (`(1, 1)`). When
/// they cannot (slow decoding), `lead` is the first frame worth starting and `stride` the spacing
/// the workers can finish in real time; frames in between are dropped on purpose and evenly
/// instead of all arriving late.
pub fn playback_plan(fetch_cost: f64, fps: f64, workers: usize) -> (i64, i64) {
    let frames_per_job = fetch_cost * fps;
    let load = frames_per_job * 1.15 / workers.max(1) as f64;
    if load <= 1.0 {
        return (1, 1);
    }
    (frames_per_job.ceil() as i64, load.ceil() as i64)
}

/// Identity of a cached frame. `revision` lets a caller invalidate frames when its data changes
/// without rebuilding the whole scheduler.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FrameKey {
    pub frame: i64,
    /// Output scale relative to full resolution (×1000), so different sizes are different frames.
    pub size: u32,
    pub revision: u64,
    /// Draft decoding: approximate, reduced-resolution frames (own key space; a paused/exact
    /// consumer never sees one).
    pub draft: bool,
}

impl FrameKey {
    pub fn new(frame: i64, scale: f32) -> Self {
        Self {
            frame,
            size: (scale * 1000.0).round().max(1.0) as u32,
            revision: 0,
            draft: false,
        }
    }
    pub fn scale(&self) -> f32 {
        self.size as f32 / 1000.0
    }
}

/// Whether a monitor frame is requested with draft decoding: only while playing, at 1/2
/// resolution or lower, and enabled.
pub fn draft_playback(playing: bool, scale: f32, enabled: bool) -> bool {
    enabled && playing && scale <= 0.5
}

struct Job {
    key: FrameKey,
    source: SharedSource,
    cancel: Arc<AtomicBool>,
    prefetch: bool,
    /// How far before this frame earlier pictures are late, so a decoder catching up can skip
    /// non-reference pictures only late frames need.
    catch_up: Option<Tick>,
    time: Tick,
    scale: f32,
    prio: u32,
    context: Context,
}

struct CachedFrame {
    frame: Arc<VideoFrame>,
    bytes: usize,
    clock: u64,
}

struct Cache {
    map: HashMap<FrameKey, CachedFrame>,
    bytes: usize,
    budget: usize,
    clock: u64,
}

impl Cache {
    fn insert(&mut self, key: FrameKey, frame: Arc<VideoFrame>) {
        let bytes = frame.estimated_bytes();
        self.clock += 1;
        if let Some(old) = self.map.remove(&key) {
            self.bytes = self.bytes.saturating_sub(old.bytes);
        }
        if bytes > self.budget {
            return;
        }
        self.bytes += bytes;
        self.map.insert(
            key,
            CachedFrame {
                frame,
                bytes,
                clock: self.clock,
            },
        );
        // Evict the least-recently-used until within budget.
        while self.bytes > self.budget {
            let victim = self
                .map
                .iter()
                .min_by_key(|(_, v)| v.clock)
                .map(|(k, _)| *k);
            match victim {
                Some(k) => {
                    if let Some(v) = self.map.remove(&k) {
                        self.bytes = self.bytes.saturating_sub(v.bytes);
                    }
                }
                None => break,
            }
        }
    }
}

struct Shared {
    queue: Mutex<VecDeque<Job>>,
    cv: Condvar,
    done: Mutex<Cache>,
    in_flight: Mutex<Vec<(FrameKey, Arc<AtomicBool>, bool)>>,
    fetch_cost: Mutex<f64>,
    workers: usize,
    stop: AtomicBool,
    stats: Stats,
}

/// Cumulative scheduler counters (atomic so workers and the caller can share them).
#[derive(Default)]
pub struct Stats {
    pub jobs: AtomicU64,
    pub failed: AtomicU64,
    pub cancelled: AtomicU64,
    pub prefetch: AtomicU64,
    pub hits: AtomicU64,
    pub misses: AtomicU64,
}

/// A handle to the running worker pool. Drop it to stop the workers.
pub struct FrameScheduler {
    shared: Arc<Shared>,
    workers: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

impl Drop for FrameScheduler {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl FrameScheduler {
    pub fn new(workers: usize, budget_bytes: usize) -> Self {
        let workers = workers.max(1);
        let shared = Arc::new(Shared {
            queue: Mutex::new(VecDeque::new()),
            cv: Condvar::new(),
            done: Mutex::new(Cache {
                map: HashMap::new(),
                bytes: 0,
                budget: budget_bytes.max(16 << 20),
                clock: 0,
            }),
            in_flight: Mutex::new(Vec::new()),
            fetch_cost: Mutex::new(0.0),
            workers,
            stop: AtomicBool::new(false),
            stats: Stats::default(),
        });
        let mut worker_threads = Vec::with_capacity(workers);
        for _ in 0..workers {
            let sh = shared.clone();
            let worker = std::thread::Builder::new()
                .name("rv-playback-worker".into())
                .spawn(move || worker(sh))
                .expect("spawn playback worker");
            worker_threads.push(worker);
        }
        Self {
            shared,
            workers: Mutex::new(worker_threads),
        }
    }

    /// The frame, if it is already decoded and cached.
    pub fn cached(&self, key: FrameKey) -> Option<Arc<VideoFrame>> {
        let mut done = self
            .shared
            .done
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let clock = done.clock + 1;
        let found = done.map.get_mut(&key).map(|v| {
            v.clock = clock;
            v.frame.clone()
        });
        done.clock = clock;
        found
    }

    /// Whether the next `PREROLL_FRAMES` frames from `key` are all ready.
    pub fn preroll_ready(&self, key: FrameKey, speed: f64, last: i64) -> bool {
        let step = (speed.abs().max(1.0) as i64) * if speed < 0.0 { -1 } else { 1 };
        (0..PREROLL_FRAMES)
            .map(|i| key.frame + i * step)
            .filter(|f| *f >= 0 && *f <= last)
            .all(|f| self.cached(FrameKey { frame: f, ..key }).is_some())
    }

    /// Current per-frame fetch cost estimate (seconds), used by [`playback_plan`].
    pub fn fetch_cost(&self) -> f64 {
        *self
            .shared
            .fetch_cost
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn stats(&self) -> (u64, u64, u64, u64, u64, u64) {
        let s = &self.shared.stats;
        (
            s.jobs.load(Ordering::Relaxed),
            s.failed.load(Ordering::Relaxed),
            s.cancelled.load(Ordering::Relaxed),
            s.prefetch.load(Ordering::Relaxed),
            s.hits.load(Ordering::Relaxed),
            s.misses.load(Ordering::Relaxed),
        )
    }

    /// Cancel all queued and running work and wake the worker pool. Running sources that poll
    /// [`rv_media::cancel::cancelled`] can stop before finishing their current decode request.
    /// Safe to call repeatedly; workers exit after any active source request returns.
    pub fn shutdown(&self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        for (_, cancel, _) in self
            .shared
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
        {
            cancel.store(true, Ordering::Relaxed);
        }
        self.shared.cv.notify_all();
    }

    /// Cancel all work and wait for worker threads to exit. This is intended for explicit
    /// session teardown; use [`Self::shutdown`] when the host must not block.
    pub fn shutdown_and_wait(&self) {
        self.shutdown();
        let workers =
            std::mem::take(&mut *self.workers.lock().unwrap_or_else(PoisonError::into_inner));
        for worker in workers {
            let _ = worker.join();
        }
    }

    pub fn cache_usage(&self) -> (usize, usize) {
        let c = self
            .shared
            .done
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        (c.bytes, c.budget)
    }

    pub fn set_cache_budget(&self, bytes: usize) {
        let mut c = self
            .shared
            .done
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        c.budget = bytes.max(16 << 20);
        if c.bytes > c.budget
            && let Some(k) = c.map.keys().next().copied()
        {
            let v = c.map.get(&k).map(|v| v.frame.clone());
            if let Some(v) = v {
                c.insert(k, v);
            }
        }
    }

    /// Request one frame at a priority. Lower `prio` is more urgent (0 = the frame due now).
    pub fn request(
        &self,
        key: FrameKey,
        source: SharedSource,
        time: Tick,
        prio: u32,
        prefetch: bool,
        catch_up: Option<Tick>,
        context: Context,
    ) {
        self.request_job(Job {
            key,
            source,
            cancel: Arc::new(AtomicBool::new(false)),
            prefetch,
            catch_up,
            time,
            scale: key.scale(),
            prio,
            context,
        });
    }

    fn request_job(&self, job: Job) {
        if self.cached(job.key).is_some() {
            self.shared.stats.hits.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let mut q = self
            .shared
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = q.iter_mut().find(|j| j.key == job.key) {
            existing.prio = existing.prio.min(job.prio);
            existing.prefetch &= job.prefetch;
            drop(q);
            self.shared.stats.hits.fetch_add(1, Ordering::Relaxed);
            return;
        }
        // A new frame due now replaces the one asked before in the same "view" (scale): seeking
        // and scrubbing ask one per refresh; without this the oldest would decode first.
        if job.prio == 0 {
            let waiting = q.len();
            q.retain(|j| !(j.prio == 0 && !j.prefetch && j.key.size == job.key.size));
            self.shared
                .stats
                .cancelled
                .fetch_add(waiting.saturating_sub(q.len()) as u64, Ordering::Relaxed);
            for (_, c, prefetch) in self
                .shared
                .in_flight
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
            {
                if !prefetch {
                    c.store(true, Ordering::Relaxed);
                }
            }
        }
        self.shared.stats.misses.fetch_add(1, Ordering::Relaxed);
        q.push_back(job);
        drop(q);
        self.shared.cv.notify_one();
    }

    /// Playback scheduling: the frame due now first, then the next frames in display order.
    /// When frames cost more than the frame interval, frames that cannot be ready in time are
    /// not started and the workers get evenly spaced frames they can finish ([`playback_plan`]).
    /// During preroll every frame is wanted.
    pub fn schedule_playback(
        &self,
        key: FrameKey,
        source: SharedSource,
        rate: FrameRate,
        speed: f64,
        preroll: bool,
        context: Context,
    ) {
        let dir = if speed < 0.0 { -1 } else { 1 };
        let step = speed.abs().max(1.0) as i64;
        let fps = rate.as_f64() * speed.abs().max(1.0) / step as f64;
        let (lead, stride) = if preroll {
            (1, 1)
        } else {
            playback_plan(self.fetch_cost(), fps, self.shared.workers)
        };
        if lead <= 1 {
            self.request(
                key,
                source.clone(),
                rate.tick_of(key.frame),
                0,
                false,
                (!preroll && dir > 0).then_some(Tick::ZERO),
                context.clone(),
            );
        }
        let ahead = if preroll {
            (PREROLL_FRAMES - 1).max(0)
        } else {
            prefetch_depth(speed)
        };
        for i in 0..ahead {
            let f = key.frame + (lead + i * stride) * dir * step;
            if f >= 0 {
                let late = (!preroll && dir > 0).then(|| rate.tick_of(f) - rate.tick_of(key.frame));
                self.request(
                    FrameKey { frame: f, ..key },
                    source.clone(),
                    rate.tick_of(f),
                    i as u32 + 1,
                    true,
                    late,
                    context.clone(),
                );
            }
        }
        // Drop queued jobs for this size that are behind the playhead (forward play) or too far
        // ahead; cancel running ones so a worker does not finish a frame playback has passed.
        let (size, rev, cur) = (key.size, key.revision, key.frame);
        let span = (lead + ahead * stride) * step + 26;
        let ahead_of = |k: &FrameKey| (k.frame - cur) * dir >= 0 && (k.frame - cur).abs() < span;
        self.shared
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|j| j.key.size != size || (j.key.revision <= rev && ahead_of(&j.key)));
        for (k, c, _) in self
            .shared
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
        {
            if k.size == size && !(k.revision <= rev && ahead_of(k)) {
                c.store(true, Ordering::Relaxed);
            }
        }
    }

    /// Stop playback: drop queued prefetch jobs and cancel the running ones.
    pub fn stop_prefetch(&self) {
        self.shared
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|j| !j.prefetch);
        for (_, c, prefetch) in self
            .shared
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
        {
            if *prefetch {
                c.store(true, Ordering::Relaxed);
            }
        }
    }
}

fn worker(sh: Arc<Shared>) {
    loop {
        let job = {
            let mut q = sh.queue.lock().unwrap_or_else(PoisonError::into_inner);
            loop {
                if sh.stop.load(Ordering::Relaxed) {
                    return;
                }
                if !q.is_empty() {
                    let best = q
                        .iter()
                        .enumerate()
                        .min_by_key(|(i, j)| (j.prio, *i))
                        .map(|(i, _)| i)
                        .unwrap_or(0);
                    if let Some(job) = q.remove(best) {
                        break job;
                    }
                }
                q = sh.cv.wait(q).unwrap_or_else(PoisonError::into_inner);
            }
        };
        sh.in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((job.key, job.cancel.clone(), job.prefetch));
        let started = Instant::now();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            job.context.clone().run(|| {
                rv_media::cancel::with_cancel(&job.cancel, || {
                    rv_media::cancel::with_catch_up(job.catch_up, || {
                        rv_media::cancel::with_draft(job.key.draft, || {
                            let req = FrameRequest {
                                time: job.time,
                                scale: job.scale,
                            };
                            job.source.video_frame(req)
                        })
                    })
                })
            })
        }));
        let elapsed = started.elapsed().as_secs_f64();
        {
            let mut cost = sh.fetch_cost.lock().unwrap_or_else(PoisonError::into_inner);
            *cost = if *cost == 0.0 {
                elapsed
            } else {
                *cost * 0.9 + elapsed * 0.1
            };
        }
        match result {
            Ok(Ok(frame)) if !job.cancel.load(Ordering::Relaxed) => {
                sh.done
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(job.key, frame);
                sh.stats.jobs.fetch_add(1, Ordering::Relaxed);
                if job.prefetch {
                    sh.stats.prefetch.fetch_add(1, Ordering::Relaxed);
                }
            }
            Ok(Ok(_)) => {
                sh.stats.cancelled.fetch_add(1, Ordering::Relaxed);
            }
            Ok(Err(e)) => {
                if job.cancel.load(Ordering::Relaxed) {
                    sh.stats.cancelled.fetch_add(1, Ordering::Relaxed);
                } else {
                    sh.stats.failed.fetch_add(1, Ordering::Relaxed);
                    log::debug!("playback frame fetch failed: {e}");
                }
            }
            Err(_) => {
                sh.stats.failed.fetch_add(1, Ordering::Relaxed);
                log::error!("playback frame job panicked; the worker continues");
            }
        }
        sh.in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(k, c, _)| !(*k == job.key && Arc::ptr_eq(c, &job.cancel)));
    }
}

/// Estimated heap size of a decoded frame, for the byte-budgeted cache.
trait EstimatedBytes {
    fn estimated_bytes(&self) -> usize;
}
impl EstimatedBytes for VideoFrame {
    fn estimated_bytes(&self) -> usize {
        match &self.data {
            rv_frame::PixelData::Rgba8(v) => v.len(),
            rv_frame::PixelData::RgbaF32(v) => v.len() * 4,
            rv_frame::PixelData::Yuv8 { planes, alpha, .. } => {
                planes.iter().map(|p| p.len()).sum::<usize>()
                    + alpha.as_ref().map_or(0, |p| p.len())
            }
            rv_frame::PixelData::Yuv16 { planes, alpha, .. } => {
                (planes.iter().map(|p| p.len()).sum::<usize>()
                    + alpha.as_ref().map_or(0, |p| p.len()))
                    * 2
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_keeps_every_frame_when_workers_keep_up() {
        assert_eq!(playback_plan(0.01, 30.0, 4), (1, 1));
        assert_eq!(playback_plan(0.001, 24.0, 2), (1, 1));
    }

    #[test]
    fn plan_drops_evenly_when_frames_cost_too_much() {
        let (lead, stride) = playback_plan(0.1, 30.0, 1);
        assert!(lead >= 3, "first frame worth starting: {lead}");
        assert!(
            stride >= 3,
            "workers can only finish every {stride}th frame"
        );
        assert!(stride > 1, "frames in between are dropped on purpose");
    }

    #[test]
    fn prefetch_scales_with_speed() {
        assert_eq!(prefetch_depth(1.0), 14);
        assert_eq!(prefetch_depth(2.0), 24);
        assert_eq!(prefetch_depth(-2.0), 24);
    }

    #[test]
    fn key_scale_round_trips() {
        let k = FrameKey::new(10, 0.5);
        assert_eq!(k.size, 500);
        assert!((k.scale() - 0.5).abs() < 1e-6);
    }

    #[test]
    fn draft_only_at_low_scale_while_playing() {
        assert!(draft_playback(true, 0.5, true));
        assert!(!draft_playback(true, 0.75, true));
        assert!(!draft_playback(false, 0.5, true));
        assert!(!draft_playback(true, 0.5, false));
    }
}
