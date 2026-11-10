# Changes against upstream tiny_http 0.12.0

This directory is a copy of the `tiny_http` 0.12.0 crate (MIT OR Apache-2.0, see the LICENSE files)
with one change, made for nexora:

* `src/util/task_pool.rs`, `TaskPool::spawn`: the test `waiting_tasks == 0` became
  `waiting_tasks <= queue.len()`; a unit test (`burst_of_blocking_tasks_all_start`) was added.

Why: with upstream's logic, when a browser opened several keep-alive connections at the same moment
(Chrome opens up to 6 per host) one or two of them could be left without a worker thread. Their
requests were never read, and the page hung until another connection closed. Back to back
`spawn` calls lost tasks in 98 of 100 test rounds before the change and in 0 of 100 after it.

Unused files of the published crate (examples, benches, tests, CI configuration) were removed.
If upstream fixes the problem, this directory can be deleted and `Cargo.toml` pointed back to crates.io.
