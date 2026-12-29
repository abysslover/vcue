//! Contract tests for `gpu_batch_scheduler` (`go.py` ~80s portioning and `$TMPDIR/g9/<machine>.lock` flock).

use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use vcue_job::{
    gpu_machine_lock_path, partition_jobs_into_portions, GpuMachineLock, RenderBatchJob,
    DEFAULT_PORTION_BUDGET_SECS,
};

fn still_job(i: usize) -> RenderBatchJob {
    RenderBatchJob {
        out: format!("pose/s_{i}.png"),
        make: "still".to_string(),
        args: json!({ "prompt": "ok", "images": ["a.png"], "seed": i }),
        shot_id: None,
        tier: None,
        select: true,
    }
}

fn film_job(i: usize, frames: u32) -> RenderBatchJob {
    RenderBatchJob {
        out: format!("films/f_{i}.mp4"),
        make: "film".to_string(),
        args: json!({ "prompt": "ok", "seed": i, "w": 672, "h": 384, "n": frames }),
        shot_id: None,
        tier: None,
        select: true,
    }
}

#[test]
fn partitions_match_go_py_80s_budget_and_homogeneous_still_first_order() {
    let mut jobs = Vec::new();
    // Mix film and still jobs in unsorted order: 10 stills (9s each) + 5 films (90f -> 8 + 21.6 = 29.6s each)
    jobs.push(film_job(1, 90));
    for i in 1..=10 {
        jobs.push(still_job(i));
    }
    for i in 2..=5 {
        jobs.push(film_job(i, 90));
    }

    let portions = partition_jobs_into_portions(jobs, DEFAULT_PORTION_BUDGET_SECS);
    // 10 stills: 8 * 9 = 72 < 80, 9 * 9 = 81 >= 80 -> [8 stills, 2 stills]
    // 5 films (29.6s each): 2 * 29.6 = 59.2 < 80, 3 * 29.6 = 88.8 >= 80 -> [2 films, 2 films, 1 film]
    assert_eq!(portions.len(), 5);
    assert_eq!(portions[0].len(), 8);
    assert!(portions[0].iter().all(|j| j.make == "still"));
    assert_eq!(portions[1].len(), 2);
    assert!(portions[1].iter().all(|j| j.make == "still"));
    assert_eq!(portions[2].len(), 2);
    assert!(portions[2].iter().all(|j| j.make == "film"));
    assert_eq!(portions[3].len(), 2);
    assert!(portions[3].iter().all(|j| j.make == "film"));
    assert_eq!(portions[4].len(), 1);
    assert!(portions[4].iter().all(|j| j.make == "film"));
}

static TMPDIR_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn gpu_machine_lock_resolves_under_tmpdir_g9_requires_tmpdir_and_serializes_holders() {
    let _lock = TMPDIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    struct TmpRestore(Option<std::ffi::OsString>);
    impl Drop for TmpRestore {
        fn drop(&mut self) {
            match &self.0 {
                Some(v) => std::env::set_var("TMPDIR", v),
                None => std::env::remove_var("TMPDIR"),
            }
        }
    }
    let _restore = TmpRestore(std::env::var_os("TMPDIR"));
    std::env::remove_var("TMPDIR");
    assert!(
        gpu_machine_lock_path("gpu1").is_err(),
        "gpu_machine_lock_path must refuse unset TMPDIR"
    );

    let test_tmp = std::env::temp_dir().join(format!("vcue_sched_lock_{}", std::process::id()));
    std::fs::create_dir_all(&test_tmp).unwrap();
    std::env::set_var("TMPDIR", &test_tmp);
    let p = gpu_machine_lock_path("gpu1").expect("resolve with TMPDIR");
    assert!(p.ends_with("g9/gpu1.lock"), "path={}", p.display());

    let custom_lock = test_tmp
        .join("g9")
        .join(format!("test_flock_{}.lock", std::process::id()));
    let guard = GpuMachineLock::acquire_path(&custom_lock).expect("first lock");
    assert!(
        GpuMachineLock::try_acquire_path(&custom_lock).is_err(),
        "non-blocking try_acquire must fail while lock is held"
    );
    let acquired = Arc::new(AtomicBool::new(false));
    let acq2 = Arc::clone(&acquired);
    let lock_path2 = custom_lock.clone();

    let t0 = Instant::now();
    let handle = thread::spawn(move || {
        let _g2 = GpuMachineLock::acquire_path(&lock_path2).expect("second lock");
        acq2.store(true, Ordering::SeqCst);
        Instant::now()
    });

    thread::sleep(Duration::from_millis(80));
    assert!(
        !acquired.load(Ordering::SeqCst),
        "second holder MUST block while first holds flock"
    );
    drop(guard);

    let t_done = handle.join().unwrap();
    assert!(acquired.load(Ordering::SeqCst));
    assert!(t_done.duration_since(t0) >= Duration::from_millis(70));
    let _ = std::fs::remove_dir_all(&test_tmp);
}
