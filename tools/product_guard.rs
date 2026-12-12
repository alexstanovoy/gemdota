// Also compiled in isolation as a negative fixture by tools/check-product.
#[cfg(all(
    gemdota_product,
    any(feature = "snapshot", feature = "deterministic-render")
))]
compile_error!("DotaOSS product cannot contain test features");
