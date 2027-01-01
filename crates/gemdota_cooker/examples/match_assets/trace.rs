//! Collect only the asset working set from a demo. No timeline, decisions,
//! particle control points or player identity enter the game client.
use super::Result;
use dotadem::{
    DemoMessage, DemoReader, FrameKind, Message,
    kinds::{base_game_events, base_user_messages, dota_user_messages},
    packet_messages,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;

#[derive(Default)]
pub struct Trace {
    pub heroes: BTreeSet<String>,
    pub sounds: BTreeMap<u32, usize>,
    pub particles: BTreeMap<u64, usize>,
}
impl Trace {
    pub fn read(file: &Path) -> Result<Self> {
        let mut bytes = Vec::new();
        let mut decoder = ruzstd::decoding::StreamingDecoder::new(File::open(file)?)?;
        decoder
            .by_ref()
            .take((512 << 20) + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > 512 << 20 {
            return Err("demo exceeds fixture size".into());
        }
        let mut reader = DemoReader::new(Cursor::new(&bytes[..]))?;
        let mut trace = Trace::default();
        let info_offset = u64::from(reader.header().file_info_offset);
        if info_offset == 0 {
            return Err("missing file info".into());
        }
        reader.seek_to_offset(info_offset)?;
        let frame = reader.next().ok_or("missing file info")??;
        let DemoMessage::FileInfo(info) = frame.decode()? else {
            return Err("invalid match header".into());
        };
        let dota = info
            .game_info()?
            .ok_or("missing game info")?
            .dota()?
            .ok_or("missing Dota summary")?;
        for player in dota.player_info() {
            trace
                .heroes
                .insert(player?.hero_name.ok_or("unknown hero")?.to_owned());
        }
        if trace.heroes.len() != 10 {
            return Err("requires a complete ten-hero replay".into());
        }
        for frame in DemoReader::new(&bytes[..])? {
            let frame = frame?;
            if !matches!(frame.kind, FrameKind::Packet | FrameKind::SignonPacket) {
                continue;
            }
            for message in packet_messages(&frame.payload) {
                let message = message?;
                if !matches!(
                    message.kind,
                    base_game_events::SOS_START_SOUND_EVENT
                        | base_user_messages::PARTICLE_MANAGER
                        | dota_user_messages::PARTICLE_MANAGER
                ) {
                    continue;
                }
                match message.decode()? {
                    Message::SoundEventStart(event) => {
                        if let Some(hash) = event.soundevent_hash {
                            *trace.sounds.entry(hash).or_default() += 1;
                        }
                    }
                    Message::ParticleManager(manager) => {
                        if let Some(name) = manager
                            .create_particle()?
                            .and_then(|v| v.particle_name_index)
                        {
                            *trace.particles.entry(name).or_default() += 1;
                        }
                    }
                    _ => (),
                }
            }
        }
        println!(
            "match {:?}, heroes {}, {} sound starts, {} particle creates",
            dota.match_id,
            trace.heroes.len(),
            trace.sounds.values().sum::<usize>(),
            trace.particles.values().sum::<usize>()
        );
        Ok(trace)
    }
}
