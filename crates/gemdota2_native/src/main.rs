#[cfg(all(
    gemdota_product,
    any(feature = "snapshot", feature = "deterministic-render")
))]
compile_error!("DotaOSS product cannot contain test features");

use gemdota2_engine::api::{Clock, ClockPort};
use std::time::{Duration, Instant};

struct Native(Instant);

#[expect(clippy::disallowed_methods, reason = "native monotonic clock port")]
impl ClockPort for Native {
    fn read(&self) -> Duration {
        self.0.elapsed()
    }
}

#[expect(clippy::disallowed_methods, reason = "native process origin")]
fn main() -> Result<(), gemdota2_engine::api::ClockError> {
    let mut clock = Clock::new(Native(Instant::now()));
    clock.now().map(|_| ())
}

#[cfg(gemdota_product)]
const _: () = assert!(
    gemdota2_engine::api::PRODUCT_SAFE,
    "DotaOSS product cannot contain test features"
);
