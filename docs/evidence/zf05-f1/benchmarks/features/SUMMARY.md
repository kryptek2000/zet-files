# ZET Files ZF-05 feature-worker benchmark

- Date (UTC): 2026-12-23T05:20:54Z
- Binary: `/home/bandit/Projects/zet-files/target/release/zet-files`
- Binary SHA-256: `2543bc4eb75688f46216697d33f5d23e14e3fc69b64d674e5c4b8b771414665d`
- Fixture: 10156 entries / 10152 files / 11422794 logical bytes (disposable; compare left/right, duplicate pairs, hardlinks, sparse files, symlink)
- Method: `zet-files --benchmark-zf05-json` exercising the production headless workers (`DuplicateClient`, `StorageClient`, `CompareClient`, `CollectionClient`) twice each: cold = first request after fixture creation, warm = immediate repeat. Page cache is not dropped; timings are wall-clock from request submission to `Finished` and include worker scheduling and bounded-channel delivery.
- Worker process wall time for all four cold+warm queries: 1296.739 ms.

| Worker | Cold ms | Warm ms | Result |
|---|---:|---:|---|
| Duplicate discovery (size → hash → byte verify) | 214.685 | 212.096 | 2561 groups; conservative reclaimable estimate 10218152 bytes; hardlink paths distinguished |
| Storage Intelligence scan | 43.577 | 39.377 | 10157 nodes; logical 11418570 B; allocated 41533440 B (hardlinks counted once, sparse savings reported separately) |
| Directory compare (verified content) | 366.328 | 380.386 | 5000 entries; 5000 content-verified |
| Smart Collections filter resolution | 16.279 | 17.73 | 5000 matched files |

Scope note: this is a headless production-worker benchmark for the new ZF-05 operations; it does not measure UI compositor frame pacing. Explorer responsiveness against the accepted baseline is measured separately with `tools/bench/run_benchmarks.py` and recorded under `../explorer/`.
