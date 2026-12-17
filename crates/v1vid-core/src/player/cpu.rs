//! CPU affinity helpers shared by the PCM and native-DSD callbacks.

use std::sync::OnceLock;

/// Reads the kernel's isolated CPU list (`/sys/devices/system/cpu/isolated`).
///
/// The set cannot change while the process runs, so it is parsed once and
/// reused by every stream start instead of reading sysfs again for each track.
pub(super) fn isolated_cpus() -> &'static [usize] {
    static ISOLATED: OnceLock<Vec<usize>> = OnceLock::new();
    ISOLATED
        .get_or_init(|| {
            let Ok(text) = std::fs::read_to_string("/sys/devices/system/cpu/isolated") else {
                return Vec::new();
            };
            let mut cpus = Vec::new();
            for part in text.trim().split(',') {
                if part.is_empty() {
                    continue;
                }
                match part.split_once('-') {
                    Some((start, end)) => {
                        if let (Ok(start), Ok(end)) = (start.parse::<usize>(), end.parse::<usize>())
                        {
                            cpus.extend(start..=end);
                        }
                    }
                    None => {
                        if let Ok(cpu) = part.parse::<usize>() {
                            cpus.push(cpu);
                        }
                    }
                }
            }
            cpus.retain(|&cpu| cpu < libc::CPU_SETSIZE as usize);
            cpus
        })
        .as_slice()
}

/// Pins the current thread to the given CPUs; returns true on success.
pub(super) fn pin_current_thread(cpus: &[usize]) -> bool {
    if cpus.is_empty() {
        return false;
    }
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        for &cpu in cpus {
            libc::CPU_SET(cpu, &mut set);
        }
        libc::sched_setaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &set) == 0
    }
}
