READY 49685329
sweep-hud-gps: gps-complete (wts-nav) 22 uncited + 9 untested -> 1 uncited (15.5, needs the stored k-DOP loader, deferred in spec); hud-complete 3 uncited + 4 untested -> 0.
New: parity_sweep.rs tests (3.4/11.2-11.4/16.6), curve_group (16.4 grouping only; 3.2/5.0 choice ambiguous in spec), cites above existing tests.
cargo test --release -p wts-nav: test result: ok. 119 passed; 0 failed. wts-app not rerun (comment-only edits).
