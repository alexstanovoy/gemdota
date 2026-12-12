#[cfg(all(
    gemdota_product,
    any(feature = "snapshot", feature = "deterministic-render")
))]
compile_error!("DotaOSS product cannot contain test features");

use gemdota2_engine::api::ClockPort;
use std::time::Duration;

/// Browser monotonic stamp supplied at callback entry, relative to performance.timeOrigin.
#[derive(Default)]
pub struct Browser {
    pub stamp: Duration,
}

impl ClockPort for Browser {
    fn read(&self) -> Duration {
        self.stamp
    }
}

#[cfg(gemdota_product)]
const _: () = assert!(
    gemdota2_engine::api::PRODUCT_SAFE,
    "DotaOSS product cannot contain test features"
);
