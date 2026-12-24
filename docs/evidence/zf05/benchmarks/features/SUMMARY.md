# ZET Files ZF-05 feature-worker benchmark

- Date (UTC): 2026-12-22T23:56:07Z
- Binary: `/home/bandit/Projects/zet-files/target/release/zet-files`
- Binary SHA-256: `238c6f1a3dfd33a3c164faa9d3231457805cf4d812a97792a3f075d65e920a40`
- Fixture: 10156 entries / 10152 files / 11422794 logical bytes (disposable; compare left/right, duplicate pairs, hardlinks, sparse files, symlink)
- Method: `zet-files --benchmark-zf05-json` exercising the production headless workers (`DuplicateClient`, `StorageClient`, `CompareClient`, `CollectionClient`) twice each: cold = first request after fixture creation, warm = immediate repeat. Page cache is not dropped; timings are wall-clock from request submission to `Finished` and include worker scheduling and bounded-channel delivery.
- Worker process wall time for all four cold+warm queries: 958.275 ms.

| Worker | Cold ms | Warm ms | Result |
|---|---:|---:|---|
| Duplicate discovery (size → hash → byte verify) | 219.261 | 219.729 | 2561 groups; conservative reclaimable estimate 10222376 bytes; hardlink paths distinguished |
| Storage Intelligence scan | 41.438 | 39.835 | 10157 nodes; logical 11418570 B; allocated 41533440 B (hardlinks counted once, sparse savings reported separately) |
| Directory compare (verified content) | 196.381 | 198.628 | 5000 entries; 5000 content-verified |
| Smart Collections filter resolution | 18.802 | 17.626 | 5000 matched files |

Scope note: this is a headless production-worker benchmark for the new ZF-05 operations; it does not measure UI compositor frame pacing. Explorer responsiveness against the accepted baseline is measured separately with `tools/bench/run_benchmarks.py` and recorded under `../explorer/`.
