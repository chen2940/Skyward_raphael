//! Persistent row-stripe worker pool for full-screen software compositing.
//!
//! Workers park on a [`Condvar`] whenever no frame is being composited, so
//! idle / screen-off power consumption is zero. On multi-core SoCs such as
//! Snapdragon 855 (`render_cpus = [4, 5, 6, 7]`), the calling UI thread runs
//! stripe 0 while up to three persistent workers run stripes 1..N in parallel.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};

const MAX_THREADS: usize = 4;

static RENDER_CPUS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
static POOL: OnceLock<Pool> = OnceLock::new();
static BUSY: AtomicBool = AtomicBool::new(false);

/// Configure the CPU cores that persistent render workers pin themselves to.
/// Should be called once during UI startup before the first frame is composed.
pub fn configure_render_cpus(cpus: &[usize]) {
    if let Ok(mut guard) = RENDER_CPUS.lock() {
        guard.clear();
        guard.extend_from_slice(cpus);
    }
}

#[derive(Clone, Copy)]
struct Job {
    run: unsafe fn(*const (), usize, usize),
    ctx: *const (),
    total: usize,
    stripes: usize,
    generation: u64,
}

// Safety: `Job` carries a pointer to a `Sync` closure on the caller's stack,
// and the caller blocks until every worker participating in `generation` has
// returned before the closure is dropped.
unsafe impl Send for Job {}

struct State {
    job: Option<Job>,
    generation: u64,
}

struct Pool {
    workers: usize,
    state: Mutex<State>,
    wake: Condvar,
    done_lock: Mutex<usize>,
    done: Condvar,
}

fn pool() -> &'static Pool {
    POOL.get_or_init(|| {
        let configured = RENDER_CPUS.lock().map(|g| g.clone()).unwrap_or_default();
        let available = if configured.is_empty() {
            std::thread::available_parallelism().map_or(1, usize::from)
        } else {
            configured.len()
        };
        let threads = available.clamp(1, MAX_THREADS);
        let workers = threads - 1;
        let pool = Pool {
            workers,
            state: Mutex::new(State { job: None, generation: 0 }),
            wake: Condvar::new(),
            done_lock: Mutex::new(0),
            done: Condvar::new(),
        };
        pool
    })
}

static STARTED: OnceLock<()> = OnceLock::new();

fn ensure_workers(pool: &'static Pool) {
    if pool.workers == 0 {
        return;
    }
    STARTED.get_or_init(|| {
        let cpus = RENDER_CPUS.lock().map(|g| g.clone()).unwrap_or_default();
        for id in 1..=pool.workers {
            let cpus = cpus.clone();
            let _ = std::thread::Builder::new()
                .name(format!("skyward-render-{id}"))
                .spawn(move || worker_loop(pool, id, &cpus));
        }
    });
}

#[cfg(target_os = "android")]
fn pin_worker(cpus: &[usize]) {
    if cpus.is_empty() {
        return;
    }
    let size = std::mem::size_of::<libc::cpu_set_t>();
    let (mut current, mut target) = unsafe { (std::mem::zeroed(), std::mem::zeroed()) };
    if unsafe { libc::sched_getaffinity(0, size, &mut current) } != 0 {
        return;
    }
    for &cpu in cpus {
        if cpu < libc::CPU_SETSIZE && unsafe { libc::CPU_ISSET(cpu, &current) } {
            unsafe { libc::CPU_SET(cpu, &mut target) };
        }
    }
    if unsafe { libc::CPU_COUNT(&target) } > 0 {
        let _ = unsafe { libc::sched_setaffinity(0, size, &target) };
    }
}

#[cfg(not(target_os = "android"))]
fn pin_worker(_cpus: &[usize]) {}

fn worker_loop(pool: &'static Pool, id: usize, cpus: &[usize]) {
    pin_worker(cpus);
    let mut seen = 0u64;
    loop {
        let job = {
            let mut state = pool.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if state.generation != seen
                    && let Some(job) = state.job
                {
                    seen = job.generation;
                    break job;
                }
                state = pool.wake.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };
        if id < job.stripes {
            let start = job.total * id / job.stripes;
            let end = job.total * (id + 1) / job.stripes;
            if start < end {
                let _ = catch_unwind(AssertUnwindSafe(|| unsafe { (job.run)(job.ctx, start, end) }));
            }
            let mut remaining = pool.done_lock.lock().unwrap_or_else(|e| e.into_inner());
            *remaining -= 1;
            if *remaining == 0 {
                pool.done.notify_one();
            }
        }
    }
}

/// Run `f(start_row, end_row)` across disjoint row ranges covering `0..total`.
/// Falls back to inline execution when `total` is small or the pool is busy.
pub(crate) fn for_rows<F>(total: usize, min_rows_per_stripe: usize, f: F)
where
    F: Fn(usize, usize) + Sync,
{
    if total == 0 {
        return;
    }
    let pool = pool();
    let max_stripes = pool.workers + 1;
    let stripes = (total / min_rows_per_stripe.max(1)).clamp(1, max_stripes);
    if stripes <= 1 || BUSY.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        f(0, total);
        return;
    }
    ensure_workers(pool);

    unsafe fn trampoline<F: Fn(usize, usize) + Sync>(ctx: *const (), start: usize, end: usize) {
        unsafe { (&*ctx.cast::<F>())(start, end) };
    }

    struct FinishGuard<'a>(&'a Pool);
    impl Drop for FinishGuard<'_> {
        fn drop(&mut self) {
            let mut remaining = self.0.done_lock.lock().unwrap_or_else(|e| e.into_inner());
            while *remaining > 0 {
                remaining = self.0.done.wait(remaining).unwrap_or_else(|e| e.into_inner());
            }
            drop(remaining);
            let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
            state.job = None;
            drop(state);
            BUSY.store(false, Ordering::Release);
        }
    }

    {
        let mut remaining = pool.done_lock.lock().unwrap_or_else(|e| e.into_inner());
        *remaining = stripes - 1;
    }
    {
        let mut state = pool.state.lock().unwrap_or_else(|e| e.into_inner());
        state.generation = state.generation.wrapping_add(1).max(1);
        state.job = Some(Job {
            run: trampoline::<F>,
            ctx: (&f as *const F).cast(),
            total,
            stripes,
            generation: state.generation,
        });
        pool.wake.notify_all();
    }
    let _guard = FinishGuard(pool);
    let end0 = total / stripes;
    if end0 > 0 {
        f(0, end0);
    }
}

#[derive(Clone, Copy)]
struct SendMutPtr(*mut u8);
unsafe impl Send for SendMutPtr {}
unsafe impl Sync for SendMutPtr {}
impl SendMutPtr {
    #[inline]
    fn as_ptr(self) -> *mut u8 {
        self.0
    }
}

/// Run `f(start_row, slice)` across disjoint row bands of `dst`, where each
/// row is `stride` bytes wide (`dst.len() >= rows * stride`).
pub(crate) fn for_rows_mut<F>(dst: &mut [u8], rows: usize, stride: usize, min_rows_per_stripe: usize, f: F)
where
    F: Fn(usize, &mut [u8]) + Sync,
{
    if rows == 0 || stride == 0 {
        return;
    }
    assert!(dst.len() >= rows * stride, "destination slice shorter than rows * stride");
    let base = SendMutPtr(dst.as_mut_ptr());
    for_rows(rows, min_rows_per_stripe, |start, end| {
        let len = (end - start) * stride;
        let ptr = base.as_ptr();
        // Safety: `for_rows` partitions `0..rows` into strictly disjoint
        // intervals, so each stripe accesses a disjoint byte range within `dst`.
        let slice = unsafe { std::slice::from_raw_parts_mut(ptr.add(start * stride), len) };
        f(start, slice);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_stripes_cover_every_row_exactly_once() {
        let (rows, stride) = (513, 16);
        let mut buf = vec![0u8; rows * stride];
        for_rows_mut(&mut buf, rows, stride, 64, |start, band| {
            for (offset, row) in band.chunks_exact_mut(stride).enumerate() {
                let y = start + offset;
                row.fill((y % 251) as u8 ^ 0x5a);
            }
        });
        for y in 0..rows {
            let expected = [(y % 251) as u8 ^ 0x5a; 16];
            assert_eq!(&buf[y * stride..(y + 1) * stride], &expected, "row {y}");
        }
    }
}
