//! Work on all cores whose outcome does not depend on their number.
use crate::Result;
use gemdota_assets::{Cache, EncodedStore, Pack};
use rayon::prelude::*;

/// Do `work` for every item. The results are in the order of the items, and of several errors the
/// first in that order counts.
pub(super) fn in_order<I, T>(
    items: I,
    work: impl Fn(I::Item) -> Result<T> + Sync + Send,
) -> Result<Vec<T>>
where
    I: IntoParallelIterator<Iter: IndexedParallelIterator>,
    T: Send,
{
    let done: Vec<Result<T>> = items.into_par_iter().map(work).collect();
    done.into_iter().collect()
}

/// [`Cache::store_encoded`] on all cores.
pub fn store_pack(cache: &Cache, store: &EncodedStore) -> Result<Pack> {
    store_pack_with_encoder(cache, store, None)
}

/// [`Cache::store_encoded`] on all cores, recording `encoder_stamp` in `encoder.txt` for safe
/// incremental bundle reuse.
pub fn store_pack_with_encoder(
    cache: &Cache,
    store: &EncodedStore,
    encoder_stamp: Option<&str>,
) -> Result<Pack> {
    let _lease = cache.write_lease()?;
    let pack = cache.begin_store(store)?;
    in_order(&store.bundles, |bundle| {
        Ok(cache.store_bundle(&pack, bundle)?)
    })?;
    cache.finish_store_with_encoder(store, encoder_stamp)?;
    Ok(pack)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;

    #[test]
    fn results_and_the_error_that_counts_are_those_of_the_order_of_the_items() {
        let numbers: Vec<u32> = (0..1000).collect();
        let doubled = in_order(&numbers, |n| Ok(n * 2)).expect("no error");
        assert!(
            doubled
                .iter()
                .zip(&numbers)
                .all(|(double, n)| *double == n * 2)
        );

        // The later error is there long before the earlier one.
        let (told, heard) = std::sync::mpsc::sync_channel(1);
        let heard = std::sync::Mutex::new(heard);
        let pool = rayon::ThreadPoolBuilder::new().num_threads(2).build();
        let failed = pool.expect("two threads").install(|| {
            in_order(vec!["first", "second"], |name| {
                if name == "first" {
                    let later = heard.lock().expect("one listener").recv();
                    later.expect("the second one failed");
                } else {
                    told.send(()).expect("the first one listens");
                }
                Err::<(), _>(Error::Replay(name.to_owned()))
            })
        });
        assert_eq!(
            failed.expect_err("both fail").to_string(),
            "replay stream: first"
        );
    }
}
