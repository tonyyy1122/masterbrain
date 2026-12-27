//! Graphics cards from NVIDIA, as NVIDIA's own program tells about them. It comes with
//! the driver. Others are left alone: a chip that is part of the processor shares the
//! machine's memory, which the book in `ledger` counts already.

use crate::config::Config;
use crate::proto::Gpu;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TOOL: &str = "nvidia-smi";

#[derive(Default)]
pub struct Cards {
    found: Arc<Mutex<Vec<Gpu>>>,
    at: Option<Instant>,
}

impl Cards {
    /// What was found last. Looks again beside the rest, because the answer can take a while.
    pub fn read(&mut self, config: &Config) -> Vec<Gpu> {
        // Asking wakes a laptop's card up, so it is seldom done where no job can use it.
        let used = config.grants.gpu_percent > 0 && (config.grants.build || config.grants.test);
        let every = Duration::from_secs(if used { 20 } else { 600 });
        if self.at.is_none_or(|t| t.elapsed() > every) {
            self.at = Some(Instant::now());
            let to = self.found.clone();
            let own = config.tools.get(TOOL).map(PathBuf::from);
            std::thread::spawn(move || {
                let found = own.or_else(|| crate::sys::which(TOOL)).map(look).unwrap_or_default();
                *to.lock().unwrap() = found;
            });
        }
        self.found.lock().unwrap().clone()
    }

    pub fn recheck(&mut self) {
        self.at = None;
    }
}

fn look(tool: PathBuf) -> Vec<Gpu> {
    let mut c = crate::sys::quiet(tool);
    // The name comes last, because it could have a comma in it.
    c.args(["--query-gpu=uuid,memory.total,memory.used,utilization.gpu,name", "--format=csv,noheader,nounits"]);
    crate::sys::within(c, Duration::from_secs(15)).map(|said| said.lines().filter_map(card).collect()).unwrap_or_default()
}

fn card(line: &str) -> Option<Gpu> {
    let mut parts = line.splitn(5, ',').map(str::trim);
    let id = parts.next()?;
    // It is handed to programs as it is.
    if !id.starts_with("GPU-") || id.len() > 60 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return None;
    }
    // A card that does not say how much memory it has left cannot be shared out.
    let (total_mb, used_mb) = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
    let busy = parts.next()?.parse::<f32>().map_or(0.0, |p| (p / 100.0).clamp(0.0, 1.0));
    let name: String = parts.next()?.chars().filter(|c| !c.is_control()).take(80).collect();
    Some(Gpu { id: id.into(), name, total_mb, used_mb, busy })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_is_read_from_what_nvidia_says() {
        let c = card("GPU-1b2c-3d, 8192, 512, 37, NVIDIA GeForce RTX 0000\r").unwrap();
        assert_eq!((c.id.as_str(), c.total_mb, c.used_mb), ("GPU-1b2c-3d", 8192, 512));
        assert!((c.busy - 0.37).abs() < 0.001 && c.name == "NVIDIA GeForce RTX 0000", "{c:?}");
        // How busy it is, some do not say.
        assert_eq!(card("GPU-1, 8192, 0, [N/A], A, B").map(|c| (c.busy, c.name)), Some((0.0, "A, B".into())));
        for no in ["", "NVIDIA-SMI has failed, so there is no card.", "GPU-1, [N/A], [N/A], 0, X", "GPU-1;x, 1, 1, 1, X", "0, 1, 1, 1, X"] {
            assert!(card(no).is_none(), "{no}");
        }
    }
}
