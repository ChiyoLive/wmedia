//! Windows x64 placement for the CLI's private slice pool.
use std::collections::BTreeMap;

pub(super) fn worker_mask(workers: u8) -> Option<usize> {
    let (allowed, records) = win32::cpu_sets()?;
    select(&records, allowed, workers)
}

// SYSTEM_CPU_SET_INFORMATION has a variable record size. Use the stable
// prefix through AllFlags and skip any future record types or trailing data.
fn select(mut data: &[u8], allowed: usize, workers: u8) -> Option<usize> {
    let mut cores = BTreeMap::new();
    while !data.is_empty() {
        let len = u32::from_le_bytes(data.get(..4)?.try_into().ok()?) as usize;
        if len < 8 {
            return None;
        }
        let (set, rest) = data.split_at_checked(len)?;
        data = rest;
        if set[4..8] != [0; 4] {
            continue;
        }
        let [group_lo, group_hi, cpu, core, _, _, class, flags] =
            *set.get(12..20)?.first_chunk()?;
        if group_lo != 0 || group_hi != 0 {
            return None;
        }
        let bit = 1usize.checked_shl(u32::from(cpu))?;
        // Reserved sets belong to another process unless AllocatedToTarget
        // is set. Parking is transient and must not hide a whole core class.
        if allowed & bit == 0 || flags & 6 == 2 {
            continue;
        }
        // Prefer an unparked sibling, then the lowest allowed logical CPU.
        let choice = (flags & 1, bit, class);
        let best = cores.entry(core).or_insert(choice);
        *best = choice.min(*best);
    }
    let fastest = cores.values().map(|&(_, _, class)| class).max()?;
    if cores.values().all(|&(_, _, class)| class == fastest) {
        return None;
    }
    // Let Windows balance the workers within the selected cores. Only
    // include slower cores when the pool outgrows the performance cores.
    let mut perf = 0usize;
    let mut physical = 0usize;
    for (_, bit, class) in cores.into_values() {
        physical |= bit;
        if class == fastest {
            perf |= bit;
        }
    }
    [perf, physical]
        .into_iter()
        .find(|mask| mask.count_ones() >= u32::from(workers))
}

pub(super) fn apply(mask: usize) {
    if !win32::bind(mask) {
        eprintln!("could not set slice worker affinity, keeping system scheduling");
    }
}

#[allow(unsafe_code)]
mod win32 {
    use std::ffi::c_void;
    type Handle = *mut c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> Handle;
        fn GetCurrentThread() -> Handle;
        fn GetProcessAffinityMask(
            process: Handle,
            process_mask: *mut usize,
            system_mask: *mut usize,
        ) -> i32;
        fn GetProcessDefaultCpuSets(
            process: Handle,
            ids: *mut u32,
            count: u32,
            needed: *mut u32,
        ) -> i32;
        fn GetSystemCpuSetInformation(
            info: *mut c_void,
            len: u32,
            written: *mut u32,
            process: Handle,
            flags: u32,
        ) -> i32;
        fn SetThreadAffinityMask(thread: Handle, mask: usize) -> usize;
    }

    pub(super) fn cpu_sets() -> Option<(usize, Vec<u8>)> {
        let (mut mask, mut system, mut count, mut size) = (0, 0, 0, 0);
        // SAFETY: current-process pseudo-handle, live writable outputs,
        // and null buffers only for the documented zero-length queries.
        let process = unsafe {
            let p = GetCurrentProcess();
            if GetProcessAffinityMask(p, &mut mask, &mut system) == 0
                || GetProcessDefaultCpuSets(p, std::ptr::null_mut(), 0, &mut count) == 0
                || count != 0
            {
                return None;
            }
            GetSystemCpuSetInformation(std::ptr::null_mut(), 0, &mut size, p, 0);
            p
        };
        if size == 0 {
            return None;
        }
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let mut written = 0;
        // SAFETY: the u64 buffer is aligned and spans at least size bytes.
        // Windows does not retain the buffer or the output pointer.
        if unsafe {
            GetSystemCpuSetInformation(buffer.as_mut_ptr().cast(), size, &mut written, process, 0)
        } == 0
            || written > size
        {
            return None;
        }
        let bytes = buffer
            .into_iter()
            .flat_map(u64::to_le_bytes)
            .take(written as usize)
            .collect();
        Some((mask, bytes))
    }

    pub(super) fn bind(mask: usize) -> bool {
        // SAFETY: the pseudo-handle refers only to this newly started
        // worker. Windows rejects a mask outside the process affinity.
        unsafe { SetThreadAffinityMask(GetCurrentThread(), mask) != 0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(cpu: u8, core: u8, class: u8) -> [u8; 32] {
        let mut r = [0; 32];
        r[0] = 32;
        r[14] = cpu;
        r[15] = core;
        r[18] = class;
        r
    }

    #[test]
    fn prefers_fast_physical_cores_and_respects_restrictions() {
        let sets = [
            record(0, 0, 0),
            record(1, 1, 1),
            record(2, 2, 1),
            record(3, 1, 1),
        ]
        .concat();
        assert_eq!(select(&sets, 15, 2), Some(6));
        assert_eq!(select(&sets, 15, 3), Some(7));
        assert_eq!(select(&sets, 15, 4), None);
        assert_eq!(select(&sets, 13, 2), Some(12));
        assert_eq!(select(&sets, 14, 2), None);
    }

    #[test]
    fn unusable_records_fall_back_to_windows() {
        let mut sets = [record(0, 0, 1), record(1, 1, 1), record(2, 2, 0)].concat();
        assert_eq!(select(&sets[..70], 7, 2), None);
        sets[19] = 2;
        assert_eq!(select(&sets, 7, 2), Some(6));
        sets[19] = 6;
        sets[64 + 19] = 1;
        assert_eq!(select(&sets, 7, 2), Some(3));
        sets[12] = 1;
        assert_eq!(select(&sets, 7, 2), None);
        sets[0] = 0;
        assert_eq!(select(&sets, 7, 2), None);
    }
}
