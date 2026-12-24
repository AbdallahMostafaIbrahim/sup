//! Shared by the two search by meaning measurements.

use std::path::PathBuf;

/// The folder with the model's files. Nothing here downloads them.
pub fn model_dir(arg: Option<String>) -> PathBuf {
    let dir = PathBuf::from(arg.expect("pass the folder with model.onnx and tokenizer.json"));
    assert!(dir.join("model.onnx").is_file(), "no model.onnx in {dir:?}");
    dir
}

/// Rows of a tab-separated file in `data/`, without comments.
pub fn rows(text: &str) -> Vec<Vec<&str>> {
    text.lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.split('\t').collect())
        .collect()
}

/// Memory only this process uses, in MB.
#[cfg(windows)]
pub fn private_mb() -> f64 {
    use windows_sys::Win32::System::{
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        Threading::GetCurrentProcess,
    };
    // SAFETY: zero is a valid bit pattern, and the size matches the struct.
    unsafe {
        let mut m: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut m).cast(), size);
        m.PrivateUsage as f64 / 1e6
    }
}

/// The footprint Activity Monitor shows as Memory, in MB.
#[cfg(target_os = "macos")]
pub fn private_mb() -> f64 {
    // SAFETY: zero is a valid bit pattern, and the flavor matches the struct.
    unsafe {
        let mut m: libc::rusage_info_v4 = std::mem::zeroed();
        libc::proc_pid_rusage(
            std::process::id() as i32,
            libc::RUSAGE_INFO_V4,
            (&raw mut m).cast(),
        );
        m.ri_phys_footprint as f64 / 1e6
    }
}

/// The value at a share of a sorted list.
pub fn at(sorted: &[f32], share: f64) -> f32 {
    sorted[((sorted.len() - 1) as f64 * share).round() as usize]
}

pub fn sorted(mut v: Vec<f32>) -> Vec<f32> {
    v.sort_by(f32::total_cmp);
    v
}
