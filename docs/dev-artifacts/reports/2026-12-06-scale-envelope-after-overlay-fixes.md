# Scale envelope after the overlay fixes (tasks #2134 and #2141), 2026-12-06

Branch `scale-measure-2` = the harness line `scale-envelope-1m` (73938548b) plus `overlay-gc-linear` (e70835de8, which stacks the order-preserving overlay-winner merge `overlay-merge-linear` 60880a86b and the single-pass overlay GC). Perf-gate runs on the fork, hosted Linux, single unrepeated runs. Before the fixes (same harness, loader `batch`): 1,000,000 rows left an overlay of 935,984 entries with durable watermark 103 of 1000, the hot scan took 650 s and the drain did not finish; at 200,000 rows the drain took 5,032 s; the overlay GC measured 19.2 s / 155.1 s / 1,727.9 s at 20k / 40k / 80k entries (about cubic).

## Batch loader, 1,000,000 rows (run 47693604572, phase bound 3600 s)

```
SCALE_SUMMARY mode=scaling phase=scaling_load points=1000000:26955.643 exponent=unavailable overlay_len=-
SCALE_SUMMARY mode=scaling phase=scaling_scan_hot points=1000000:662.064 exponent=unavailable overlay_len=1000000:1000
SCALE_SUMMARY mode=scaling phase=scaling_scan_snapshot_hot points=1000000:608.455 exponent=unavailable overlay_len=1000000:1000
SCALE_SUMMARY mode=scaling phase=scaling_drain points=1000000:42.095 exponent=unavailable overlay_len=1000000:0/0
SCALE_SUMMARY mode=scaling phase=scaling_scan_post_drain points=1000000:613.578 exponent=unavailable overlay_len=1000000:0
SCALE_SUMMARY mode=scaling phase=scaling_reopen points=1000000:745.285 exponent=unavailable overlay_len=-
SCALE_SUMMARY mode=scaling phase=scaling_scan_cold points=1000000:654.546 exponent=unavailable overlay_len=1000000:0
SCALE_SUMMARY mode=scaling phase=scaling_scan_snapshot_cold points=1000000:629.957 exponent=unavailable overlay_len=1000000:0
SCALE_SUMMARY mode=scaling phase=scaling_create_index_regular points=1000000:21009.998 exponent=unavailable overlay_len=-
SCALE_SUMMARY mode=scaling phase=scaling_create_index_sorted points=1000000:20643.519 exponent=unavailable overlay_len=-
```

Load 27.0 s (37.1k rows/s), overlay after load 1,000 entries, hot scan 0.66 s, drain 42 ms (overlay 0, durable = committed = 1000), restart 0.75 s, CREATE INDEX regular 21.0 s and sorted 20.6 s. Process resident-memory high-water mark 802,384 KiB, heap peak 407,766,632 bytes.

## Batch loader, 50,000 to 400,000 rows (run 47693609901)

```
SCALE_SUMMARY mode=scaling phase=scaling_load points=50000:572.084,100000:1135.627,200000:2500.121,400000:5180.492 exponent=1.06 overlay_len=-
SCALE_SUMMARY mode=scaling phase=scaling_scan_hot points=50000:22.892,100000:69.100,200000:170.650,400000:320.565 exponent=1.27 overlay_len=50000:0,100000:12000,200000:1000,400000:1000
SCALE_SUMMARY mode=scaling phase=scaling_scan_snapshot_hot points=50000:18.660,100000:52.483,200000:143.986,400000:287.954 exponent=1.32 overlay_len=50000:0,100000:12000,200000:1000,400000:1000
SCALE_SUMMARY mode=scaling phase=scaling_drain points=50000:15.346,100000:0.088,200000:3.071,400000:105.249 exponent=0.93 overlay_len=50000:0/0,100000:0/0,200000:0/0,400000:0/0
SCALE_SUMMARY mode=scaling phase=scaling_scan_post_drain points=50000:18.743,100000:50.881,200000:150.842,400000:299.687 exponent=1.33 overlay_len=50000:0,100000:0,200000:0,400000:0
SCALE_SUMMARY mode=scaling phase=scaling_reopen points=50000:449.979,100000:360.317,200000:535.830,400000:973.381 exponent=0.37 overlay_len=-
SCALE_SUMMARY mode=scaling phase=scaling_scan_cold points=50000:35.808,100000:82.322,200000:158.573,400000:320.953 exponent=1.05 overlay_len=50000:0,100000:0,200000:0,400000:0
SCALE_SUMMARY mode=scaling phase=scaling_scan_snapshot_cold points=50000:37.452,100000:70.621,200000:136.723,400000:302.293 exponent=1.00 overlay_len=50000:0,100000:0,200000:0,400000:0
SCALE_SUMMARY mode=scaling phase=scaling_create_index_regular points=50000:957.625,100000:1970.961,200000:4523.991,400000:9288.469 exponent=1.09 overlay_len=-
SCALE_SUMMARY mode=scaling phase=scaling_create_index_sorted points=50000:632.500,100000:1316.947,200000:3667.975,400000:7237.214 exponent=1.17 overlay_len=-
```

## Direct loader with the opt-in GC phase, 20,000 to 80,000 rows (run 47693614959)

```
SCALE_SUMMARY mode=scaling phase=scaling_load points=20000:733.217,40000:1387.306,80000:2981.805 exponent=1.01 overlay_len=-
SCALE_SUMMARY mode=scaling phase=scaling_scan_hot points=20000:34.319,40000:66.248,80000:142.812 exponent=1.03 overlay_len=20000:20000,40000:40000,80000:80000
SCALE_SUMMARY mode=scaling phase=scaling_scan_snapshot_hot points=20000:23.701,40000:51.071,80000:120.118 exponent=1.17 overlay_len=20000:20000,40000:40000,80000:80000
SCALE_SUMMARY mode=scaling phase=scaling_reopen points=20000:275.119,40000:414.725,80000:983.283 exponent=0.92 overlay_len=-
SCALE_SUMMARY mode=scaling phase=scaling_scan_cold points=20000:20.063,40000:40.924,80000:83.379 exponent=1.03 overlay_len=20000:0,40000:0,80000:0
SCALE_SUMMARY mode=scaling phase=scaling_scan_snapshot_cold points=20000:17.836,40000:37.384,80000:81.213 exponent=1.09 overlay_len=20000:0,40000:0,80000:0
SCALE_SUMMARY mode=scaling phase=scaling_create_index_regular points=20000:672.177,40000:1322.546,80000:2705.718 exponent=1.00 overlay_len=-
SCALE_SUMMARY mode=scaling phase=scaling_create_index_sorted points=20000:637.323,40000:1260.899,80000:2569.256 exponent=1.01 overlay_len=-
SCALE_SUMMARY mode=scaling phase=scaling_flush points=20000:72.905,40000:135.129,80000:283.111 exponent=0.98 overlay_len=-
SCALE_SUMMARY mode=scaling phase=scaling_gc_overlay points=20000:15.159,40000:33.121,80000:70.635 exponent=1.11 overlay_len=-
```

`scaling_gc_overlay` takes 15 / 33 / 71 ms (was 19.2 s / 155.1 s / 1,727.9 s) and the hot scan over a full overlay 34 / 66 / 143 ms (was 1.2 s / 5.3 s / 21.7 s): both linear.
