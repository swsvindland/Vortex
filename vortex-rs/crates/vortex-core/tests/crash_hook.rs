//! The panic hook for real, in its own test process (a hook is global).

#[test]
fn a_panic_leaves_a_report_for_the_next_start() {
    let dir = tempfile::tempdir().unwrap();
    vortex_core::crash::install_panic_hook(dir.path().to_path_buf(), "vortex-rs");
    let result = std::thread::Builder::new()
        .name("worker".into())
        .spawn(|| {
            let v: Vec<u32> = Vec::new();
            let i = v.len() + 3;
            v[i]
        })
        .unwrap()
        .join();
    assert!(result.is_err());

    let pending = vortex_core::crash::take_pending(dir.path());
    assert_eq!(pending.len(), 1);
    let report = &pending[0];
    assert!(report.message.contains("index out of bounds"), "{report:?}");
    let text = std::fs::read_to_string(&report.path).unwrap();
    assert!(text.contains(&format!("Program:  vortex-rs {}", env!("CARGO_PKG_VERSION"))), "{text}");
    assert!(text.contains("Thread:   worker"), "{text}");
    assert!(text.contains("Location: crates"), "{text}");
    assert!(text.contains("crash_hook.rs"), "{text}");
    assert!(text.contains("OS:       "), "{text}");
    // Shown once.
    assert!(vortex_core::crash::take_pending(dir.path()).is_empty());
}
