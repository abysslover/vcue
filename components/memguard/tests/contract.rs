use vcue_memguard::*;

#[test]
fn limits_default_80_100_mib_and_classify_exact_boundaries() {
    let lim = Limits::default();
    assert_eq!((lim.warn_mib, lim.limit_mib), (80, 100));
    assert!(lim.valid());
    assert!(!Limits { warn_mib: 0, limit_mib: 100 }.valid());
    assert!(!Limits { warn_mib: 100, limit_mib: 100 }.valid());
    assert!(!Limits { warn_mib: 101, limit_mib: 100 }.valid());

    assert_eq!(lim.level(0), Level::Ok);
    assert_eq!(lim.level(80 * 1024 - 1), Level::Ok);
    assert_eq!(lim.level(80 * 1024), Level::Orange);
    assert_eq!(lim.level(100 * 1024 - 1), Level::Orange);
    assert_eq!(lim.level(100 * 1024), Level::Red);
    assert_eq!(lim.level_mib(100), Level::Red);
    assert_eq!(lim.percent_of_limit(50 * 1024), 50);
}

#[test]
fn machine_level_thresholds_and_zero_total() {
    let total = 20 * 1024 * 1024;
    assert_eq!(machine_level(total / 5, total), Level::Ok);
    assert_eq!(machine_level(total / 5 - 1, total), Level::Orange);
    assert_eq!(machine_level(total / 10, total), Level::Orange);
    assert_eq!(machine_level(total / 10 - 1, total), Level::Red);
    assert_eq!(machine_level(0, 0), Level::Ok);
}

#[test]
fn episodes_fire_once_per_red_span_and_reset_on_exit_or_forget() {
    let mut ep = Episodes::default();
    assert!(!ep.ask("t1", Level::Orange));
    assert!(ep.ask("t1", Level::Red));
    assert!(!ep.ask("t1", Level::Red));
    assert!(!ep.ask("t1", Level::Orange));
    assert!(ep.ask("t1", Level::Red));
    assert!(ep.warn_main("t1", Level::Red));
    assert!(!ep.warn_main("t1", Level::Red));
    ep.forget("t1");
    assert!(ep.warn_main("t1", Level::Red));
}

#[test]
fn resume_queue_and_loop_guard_enforce_safety() {
    assert_eq!(ClosedBy::parse("guard"), Some(ClosedBy::Guard));
    assert_eq!(ClosedBy::parse("person"), Some(ClosedBy::Person));
    assert_eq!(ClosedBy::parse("other"), None);

    let mut q = ResumeQueue::new(10_000);
    assert!(!q.push("u1", ClosedBy::Person));
    assert!(q.push("g1", ClosedBy::Guard));
    assert!(!q.push("g1", ClosedBy::Guard));
    assert!(q.push("g2", ClosedBy::Guard));
    assert_eq!(q.next(1_000), Some("g1".to_string()));
    assert_eq!(q.next(10_999), None);
    assert_eq!(q.next(11_000), Some("g2".to_string()));
    assert_eq!(q.waiting(), 0);

    let mut lg = LoopGuard::default();
    let t = 1_000_000;
    assert!(lg.allowed("w1", t));
    lg.closed("w1", t);
    assert!(lg.allowed("w1", t + 1));
    lg.closed("w1", t + 300_000);
    assert!(!lg.allowed("w1", t + 400_000));
    assert!(lg.allowed("w1", t + 600_001));
}

#[test]
fn idle_stalled_and_sanitized_warning_text() {
    let idle = Idle {
        job_running: false,
        approval_pending: false,
        user_typing: false,
    };
    assert!(idle.ok());
    assert!(!Idle { job_running: true, ..idle }.ok());

    assert!(stalled(true, 600, 600));
    assert!(!stalled(false, 600, 600));
    assert!(!stalled(true, 600, 0));
    assert_eq!(quiet_text(30), "last activity just now");
    assert_eq!(quiet_text(180), "last activity 3 min ago");
    assert_eq!(quiet_text(7200), "last activity 2 h ago");

    let msg = warning_text("gui", "render\u{1b}[31m\nworker", 104, 100);
    assert!(msg.contains("104 MiB") && msg.contains("100 MiB"));
    assert!(!msg.contains('\u{1b}') && !msg.contains('\n'));
}
