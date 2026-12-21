# snapcue-frame

Plan frame requests for a video editor with an external decoder. This library only needs the Rust standard library. It operates on presentation timestamps in microseconds and leaves pixels, decoding, device selection and eviction to the caller. The API is experimental.

```rust
use snapcue_frame::{StepHints, step_wants};

let pts = [0, 41_708, 83_416, 125_125, 175_125];
let hints = StepHints::indexed(3, -1, 10, |n| pts.get(n).copied());
let mut requests = Vec::new();
step_wants(&mut requests, pts[3], &hints, -1, Some(0), 4, |t| t == pts[2]);
assert_eq!(requests[0].time_us, pts[3]);
assert!(requests.iter().any(|r| r.seek && r.time_us == pts[1]));
```

Use `collect_wants` for playback and arbitrary timeline requests. The highest-priority target comes first. Cache entries with `seek == false` should only be collected when passing them. Consult `retry_before` when a seek lands after the requested frame. Run `cargo test -p snapcue-frame` to exercise the planner.

Use `picture_budget(bytes, picture_bytes)` before planning. A 112 MiB allowance holds four UHD P010 pictures or nine UHD NV12 pictures. The minimum working pair lets the decoder resolve a display interval even when the budget is smaller. Count codec references, in-flight frames and display textures separately. With just two slots the next step follows the direction of travel.
