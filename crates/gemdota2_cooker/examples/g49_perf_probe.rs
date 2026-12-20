//! Gate `G49` Native throughput probe (`BLAKE3`, `ruzstd`, `lz4_flex` — 1T, 4T, 8T)
//! plus per-role bucket composition audit on a real cooked Pack v13 CAS store.
use gemdota2_assets::{
    BucketRole, Cache, Codec, Epoch, Kind, Pack,
    pack::bundle::{compress_frame_lz4, decode_bundle_wire, decompress_frame, hash_blake3},
};
use gemdota2_cooker::codec::encode_frame;
use std::{collections::BTreeMap, env, fs, path::PathBuf, sync::Arc, time::Instant};

const MIB: f64 = (1 << 20) as f64;

struct RealFrame {
    raw: Vec<u8>,
    zstd: Vec<u8>,
    lz4: Vec<u8>,
}

#[expect(
    clippy::disallowed_methods,
    reason = "G49 native throughput benchmark harness"
)]
fn measure_secs(f: impl FnOnce()) -> f64 {
    let start = Instant::now();
    f();
    start.elapsed().as_secs_f64()
}

fn bench_parallel<F>(threads: usize, frames: &[RealFrame], reps: usize, f: F) -> f64
where
    F: Fn(&RealFrame) -> u32 + Sync,
{
    let total_raw: usize = frames.iter().map(|fr| fr.raw.len()).sum::<usize>() * reps;
    let mut acc = 0_u64;
    let elapsed = measure_secs(|| {
        if threads <= 1 {
            for _ in 0..reps {
                for fr in frames {
                    acc = acc.wrapping_add(u64::from(f(fr)));
                }
            }
        } else {
            let total_jobs = frames.len() * reps;
            let next = std::sync::atomic::AtomicUsize::new(0);
            let sum = std::sync::atomic::AtomicU64::new(0);
            std::thread::scope(|s| {
                for _ in 0..threads {
                    s.spawn(|| {
                        let mut local = 0_u64;
                        loop {
                            let idx = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            if idx >= total_jobs {
                                break;
                            }
                            local = local.wrapping_add(u64::from(f(&frames[idx % frames.len()])));
                        }
                        sum.fetch_add(local, std::sync::atomic::Ordering::Relaxed);
                    });
                }
            });
            acc = sum.load(std::sync::atomic::Ordering::Relaxed);
        }
    });
    std::hint::black_box(acc);
    (total_raw as f64 / MIB) / elapsed
}

fn inspect_role_kinds(pack: &Pack, cache: &Cache, target_role: BucketRole) {
    let slot_kinds: Vec<Kind> = pack.slots().map(|(k, _)| k).collect();
    let mut by_kind: BTreeMap<Kind, usize> = BTreeMap::new();
    let mut meta_total = 0u64;
    let mut bulk_total = 0u64;
    let mut stored_total = 0u64;
    let epoch = Epoch::new(1);
    for (ord, bucket) in pack.buckets().iter().enumerate() {
        if bucket.role != target_role {
            continue;
        }
        stored_total += u64::from(bucket.stored_len);
        for slot in bucket.slots() {
            *by_kind.entry(slot_kinds[slot]).or_insert(0) += 1;
        }
        let req = pack
            .request_for_bucket(gemdota2_assets::BucketId(ord as u16), epoch)
            .unwrap();
        let wire = fs::read(cache.bundle_path(req)).expect("read bundle");
        let decoded = decode_bundle_wire(
            ord as u16,
            Some(req.digest()),
            req.raw_len(),
            req.raw_digest(),
            &wire,
        )
        .expect("decode bundle");
        meta_total += decoded.meta.len() as u64;
        bulk_total += decoded.bulk.len() as u64;
    }
    println!(
        "--- Role {target_role:?}: stored={:.2} MiB meta={:.2} MiB bulk={:.2} MiB ---",
        stored_total as f64 / MIB,
        meta_total as f64 / MIB,
        bulk_total as f64 / MIB,
    );
    for (kind, cnt) in &by_kind {
        println!("  {kind:?}: count={cnt}");
    }
}

fn main() {
    let mut args = env::args().skip(1);
    let mut store_dir: Option<PathBuf> = None;
    let mut dump_sample: Option<PathBuf> = None;
    let mut inspect_roles = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--store" => store_dir = args.next().map(PathBuf::from),
            "--dump-sample" => dump_sample = args.next().map(PathBuf::from),
            "--inspect-roles" => inspect_roles = true,
            other => panic!("unexpected arg: {other}"),
        }
    }
    let store_dir = store_dir.expect("pass --store DIR");
    let cache = Cache::new(&store_dir);
    let pack = Arc::new(cache.open_current().expect("open Pack v13 store"));
    println!(
        "store={} buckets={} entries={} stored={:.2} MiB raw={:.2} MiB",
        store_dir.display(),
        pack.bucket_count(),
        pack.entry_count(),
        pack.stored_bytes() as f64 / MIB,
        pack.raw_bytes() as f64 / MIB,
    );

    if inspect_roles {
        for role in [
            BucketRole::Boot,
            BucketRole::Menu,
            BucketRole::Settings,
            BucketRole::HudIcons,
            BucketRole::MatchCore,
            BucketRole::UnitsCommon,
            BucketRole::UnitsRoshan,
        ] {
            inspect_role_kinds(&pack, &cache, role);
        }
    }

    // Collect a representative ~80 MiB raw real-world sample spanning Boot, Menu, MatchCore, MapDota, and Hero.
    let epoch = Epoch::new(1);
    let sample_roles = [
        BucketRole::Boot,
        BucketRole::Menu,
        BucketRole::MatchCore,
        BucketRole::MapDota,
        BucketRole::Hero,
    ];
    let mut frames: Vec<RealFrame> = Vec::new();
    let mut raw_total = 0usize;
    let mut zstd_total = 0usize;
    let mut lz4_total = 0usize;
    let mut selected_bundles = Vec::new();

    for role in sample_roles {
        let mut role_bytes = 0usize;
        for (ord, bucket) in pack.buckets().iter().enumerate() {
            if bucket.role != role || role_bytes >= (24 << 20) {
                continue;
            }
            let req = pack
                .request_for_bucket(gemdota2_assets::BucketId(ord as u16), epoch)
                .unwrap();
            let wire = fs::read(cache.bundle_path(req)).expect("read bundle");
            let decoded = decode_bundle_wire(
                ord as u16,
                Some(req.digest()),
                req.raw_len(),
                req.raw_digest(),
                &wire,
            )
            .expect("decode bundle");
            selected_bundles.push((req, wire));
            // Split bulk into <= 4 MiB realistic frames matching Pack v13 bundle frame sizes.
            let bulk = decoded.bulk.as_bytes();
            let mut off = 0usize;
            while off < bulk.len() && role_bytes < (24 << 20) {
                let end = (off + (4 << 20)).min(bulk.len());
                let slice = &bulk[off..end];
                let (zc, zstd) = encode_frame(Codec::Zstd, slice).expect("zstd encode");
                let (lc, lz4) = compress_frame_lz4(slice).expect("lz4 encode");
                if zc == Codec::Zstd && lc == Codec::Lz4 {
                    raw_total += slice.len();
                    zstd_total += zstd.len();
                    lz4_total += lz4.len();
                    frames.push(RealFrame {
                        raw: slice.to_vec(),
                        zstd,
                        lz4,
                    });
                    role_bytes += slice.len();
                }
                off = end;
            }
        }
    }

    println!(
        "\n=== G49 Native Probe (frames={}, raw={:.2} MiB, zstd={:.2} MiB [{:.1}%], lz4={:.2} MiB [{:.1}%]) ===",
        frames.len(),
        raw_total as f64 / MIB,
        zstd_total as f64 / MIB,
        (zstd_total as f64 / raw_total as f64) * 100.0,
        lz4_total as f64 / MIB,
        (lz4_total as f64 / raw_total as f64) * 100.0,
    );

    for threads in [1usize, 4, 8] {
        let b3_mbps = bench_parallel(threads, &frames, 8, |fr| {
            let h = hash_blake3(&fr.raw);
            u32::from_le_bytes([h[0], h[1], h[2], h[3]])
        });
        let lz4_mbps = bench_parallel(threads, &frames, 8, |fr| {
            let mut dst = vec![0_u8; fr.raw.len()];
            decompress_frame(Codec::Lz4, &fr.lz4, &mut dst).expect("lz4");
            u32::from(dst[0])
        });
        let zstd_mbps = bench_parallel(threads, &frames, 3, |fr| {
            let mut dst = vec![0_u8; fr.raw.len()];
            decompress_frame(Codec::Zstd, &fr.zstd, &mut dst).expect("zstd");
            u32::from(dst[0])
        });
        println!(
            "  native {threads}T: BLAKE3={b3_mbps:8.1} MiB/s | lz4_flex={lz4_mbps:8.1} MiB/s | ruzstd={zstd_mbps:7.1} MiB/s"
        );
    }

    // End-to-end full bundle decode (BLAKE3 stored + decompress + raw_digest + wire materialize).
    let bundle_raw: usize = selected_bundles
        .iter()
        .map(|(r, _)| r.raw_len() as usize)
        .sum();
    for threads in [1usize, 4] {
        let secs = measure_secs(|| {
            if threads == 1 {
                for (req, wire) in &selected_bundles {
                    let comp = pack.decode(*req, wire).expect("decode");
                    std::hint::black_box(&comp);
                }
            } else {
                let next = std::sync::atomic::AtomicUsize::new(0);
                std::thread::scope(|s| {
                    for _ in 0..threads {
                        s.spawn(|| {
                            loop {
                                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                if i >= selected_bundles.len() {
                                    break;
                                }
                                let (req, ref wire) = selected_bundles[i];
                                let comp = pack.decode(req, wire).expect("decode");
                                std::hint::black_box(&comp);
                            }
                        });
                    }
                });
            }
        });
        println!(
            "  native e2e pack.decode ({threads}T, {} bundles, {:.1} MiB raw): {:.1} ms ({:.1} MiB/s raw)",
            selected_bundles.len(),
            bundle_raw as f64 / MIB,
            secs * 1000.0,
            (bundle_raw as f64 / MIB) / secs,
        );
    }

    if let Some(out_path) = dump_sample {
        // Dump first 8 frames (~24-32 MiB raw) for apples-to-apples Chromium WASM G49 probe.
        let take = frames.len().min(8);
        let mut buf = Vec::new();
        buf.extend_from_slice(&(take as u32).to_le_bytes());
        for fr in &frames[..take] {
            buf.extend_from_slice(&(fr.raw.len() as u32).to_le_bytes());
            buf.extend_from_slice(&(fr.zstd.len() as u32).to_le_bytes());
            buf.extend_from_slice(&(fr.lz4.len() as u32).to_le_bytes());
            buf.extend_from_slice(&fr.raw);
            buf.extend_from_slice(&fr.zstd);
            buf.extend_from_slice(&fr.lz4);
        }
        fs::write(&out_path, &buf).expect("write g49 sample");
        println!(
            "dumped {take} real frames ({:.2} MiB) to {}",
            buf.len() as f64 / MIB,
            out_path.display()
        );
    }
}
