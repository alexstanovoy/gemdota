//! Pull the production mixer offline through a fixed, half-open sample
//! interval. The scenario supplies recovery boundaries and all decoded media.
use gemdota2_audio::{Catalog, Command, Epoch, Media, Mixer, PullError, Sample};
use std::num::NonZeroUsize;

pub fn mix_offline(
    catalog: &Catalog,
    media: &Media,
    epoch: Epoch,
    commands: &[Command],
    output: &mut [[f32; 2]],
    block: NonZeroUsize,
) -> Result<usize, PullError> {
    let mut mixer = Mixer::new(catalog.routing().clone(), epoch, Sample(0));
    let mut used = 0;
    for chunk in output.chunks_mut(block.get()) {
        used += mixer.pull(media, &commands[used..], chunk)?;
    }
    Ok(used)
}
