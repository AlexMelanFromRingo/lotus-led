//! Machine load as colour: green when idle, red when pegged.
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Result;
use sysinfo::System;

use crate::config::SysMetric;
use crate::device::BLEDOMDevice;
use crate::protocol::lerp_color;

pub async fn run_system(
    device: &BLEDOMDevice,
    metric: SysMetric,
    fps: u8,
    low: [u8; 3],
    high: [u8; 3],
    flag: &AtomicBool,
) -> Result<()> {
    let dt = std::time::Duration::from_millis(
        1000 / fps.clamp(1, crate::device::MAX_PACKETS_PER_SEC as u8) as u64,
    );
    let mut sys = System::new();

    // The first CPU reading is always 0% — usage is measured between refreshes,
    // so prime it and let the minimum interval elapse before believing it.
    sys.refresh_cpu_usage();
    tokio::time::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL).await;

    while flag.load(Ordering::Relaxed) {
        let load = match metric {
            SysMetric::Cpu => {
                sys.refresh_cpu_usage();
                let cpus = sys.cpus();
                if cpus.is_empty() {
                    0.0
                } else {
                    cpus.iter().map(|c| c.cpu_usage()).sum::<f32>() / cpus.len() as f32 / 100.0
                }
            }
            SysMetric::Ram => {
                sys.refresh_memory();
                let total = sys.total_memory() as f32;
                if total > 0.0 {
                    (sys.total_memory() - sys.available_memory()) as f32 / total
                } else {
                    0.0
                }
            }
        };
        let load = load.clamp(0.0, 1.0);

        let (r, g, b) = lerp_color((low[0], low[1], low[2]), (high[0], high[1], high[2]), load);
        device.stream_color(r, g, b).await?;
        // Brighter under load, so it reads from the corner of your eye.
        device.set_brightness((40.0 + 60.0 * load).round() as u8).await?;
        tokio::time::sleep(dt).await;
    }
    Ok(())
}
