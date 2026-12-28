# wmedia_core

Shared stream, packet, frame, time and codec contracts. No codec or platform dependencies.

## Share pixels while keeping timestamps independent

This example writes a frame once, presents it twice and returns its slot to a bounded pool.

For converters, `FrameMut::size()` gives the visible size and `planes_mut()` yields disjoint `PlaneMut` views in layout order. Each has its own byte stride. Assign timestamps, damage and color after freezing.

```rust
use wmedia_core::{FramePool, Rgba, Rounding, TimeBase, Timestamp, Video};

let size = Video {
    width: 16.try_into().unwrap(),
    height: 16.try_into().unwrap(),
};
let mut pool = FramePool::<Rgba>::new(size, 1).unwrap();
let mut writer = pool.try_acquire().unwrap();
let (rgba, stride) = writer.plane_mut(0).unwrap();
for row in rgba.chunks_exact_mut(stride) {
    row[..64].fill(255);
}

let mut first = writer.freeze();
let time_base = TimeBase::new(1, 30).unwrap();
first.pts = Some(Timestamp { ticks: 0, time_base });
let mut second = first.clone();
second.pts = Some(Timestamp { ticks: 1, time_base });
let output = TimeBase::new(1, 90_000).unwrap();
assert_eq!(second.pts.unwrap().rescale(output, Rounding::Nearest).unwrap().ticks, 3000);
assert_eq!(first.pts.unwrap().ticks, 0);

drop(first);
assert!(pool.try_acquire().is_none());
drop(second);
assert!(pool.try_acquire().is_some());
```

## Decoders with several pictures in work

`decode::Queue` is the part of a decoder that does not depend on the format. It returns pictures in display order, lets go of what complete pictures refer to and passes damage on to the pictures that are predicted from a damaged one. The format decides what to decode, and a `decode::Backend` does it, on threads or on a GPU. All video decoders of this workspace use it. An application needs only `Decoder` and `Session`.
