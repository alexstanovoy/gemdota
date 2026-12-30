//! CPAL runs just the final converter. Recovery runs on the host, outside
//! the callback. A suspended or failed route never owns the engine.
pub mod coordinator;
pub mod file_dialog;
pub mod link;
pub mod loader;
pub mod recording;
pub mod seat_file;

use cpal::{
    FromSample, SampleFormat, SizedSample, StreamError, SupportedStreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use gemdota_present::api::audio::{DeviceReader, DeviceSupervisor, OutputFault, SAMPLE_RATE};

pub struct NativeDevice {
    stream: cpal::Stream,
    generation: u64,
    config: SupportedStreamConfig,
}

impl NativeDevice {
    /// Negotiate a route. Fill the initial lead before calling NativeDevice::play.
    pub fn open(supervisor: &mut DeviceSupervisor) -> Result<NativeDevice, String> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or("no default audio output")?;
        Self::open_on(supervisor, &device)
    }
    pub fn open_on(
        supervisor: &mut DeviceSupervisor,
        device: &cpal::Device,
    ) -> Result<NativeDevice, String> {
        let default = device.default_output_config().ok();
        let selected = device
            .supported_output_configs()
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|range| {
                let rate = SAMPLE_RATE.clamp(range.min_sample_rate(), range.max_sample_rate());
                range.try_with_sample_rate(rate)
            })
            .filter(usable)
            .min_by_key(|c| {
                (
                    c.channels().abs_diff(2),
                    c.sample_rate().abs_diff(SAMPLE_RATE),
                    c.sample_format() != SampleFormat::F32,
                )
            });
        let mut failure = String::from("no usable audio format");
        for config in selected.into_iter().chain(default).filter(usable) {
            let reader = supervisor.attach(config.sample_rate(), config.channels())?;
            let generation = reader.generation();
            match build(device, &config, reader) {
                Ok(stream) => {
                    return Ok(NativeDevice {
                        stream,
                        generation,
                        config,
                    });
                }
                Err(e) => {
                    failure = e;
                    supervisor.detach();
                }
            }
        }
        Err(failure)
    }
}
impl NativeDevice {
    pub fn config(&self) -> &SupportedStreamConfig {
        &self.config
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn play(&self) -> Result<(), String> {
        self.stream.play().map_err(|e| e.to_string())
    }
    pub fn pause(&self) -> Result<(), String> {
        self.stream.pause().map_err(|e| e.to_string())
    }
    /// The host can also force this after a route change by detaching first.
    pub fn recover(&mut self, supervisor: &mut DeviceSupervisor) -> Result<bool, String> {
        let status = supervisor.metrics();
        if status.active && !status.failed && status.generation == self.generation {
            return Ok(false);
        }
        let next = Self::open(supervisor)?;
        next.play()?;
        *self = next;
        Ok(true)
    }
}
fn usable(c: &SupportedStreamConfig) -> bool {
    (1..=32).contains(&c.channels())
        && (8000..=384000).contains(&c.sample_rate())
        && !c.sample_format().is_dsd()
}
fn build(
    device: &cpal::Device,
    format: &SupportedStreamConfig,
    reader: DeviceReader,
) -> Result<cpal::Stream, String> {
    let config = format.config();
    macro_rules! formats {($($ty:ident=$t:ty),+) => {
        match format.sample_format(){
            $(SampleFormat::$ty=>stream::<$t>(device,&config,reader),)+
            _=>Err("unsupported output sample format".into())
        }
    }}
    formats!(
        F32 = f32,
        F64 = f64,
        I16 = i16,
        U16 = u16,
        I8 = i8,
        U8 = u8,
        I24 = cpal::I24,
        U24 = cpal::U24,
        I32 = i32,
        U32 = u32,
        I64 = i64,
        U64 = u64
    )
}
fn stream<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut reader: DeviceReader,
) -> Result<cpal::Stream, String> {
    let report = reader.reporter();
    device
        .build_output_stream(
            config,
            move |out: &mut [T], _| reader.convert(out, convert::<T>),
            move |error| {
                report(match error {
                    StreamError::BufferUnderrun => OutputFault::Underrun,
                    _ => OutputFault::Disconnected,
                })
            },
            None,
        )
        .map_err(|e| e.to_string())
}

fn convert<T: SizedSample + FromSample<f32>>(sample: f32) -> T {
    // Integer conversion accepts half-open full scale.
    T::from_sample(if T::FORMAT.is_float() {
        sample
    } else {
        sample.min(1_f32.next_down())
    })
}

#[test]
fn integer_full_scale_and_unsigned_silence_are_valid() {
    assert_eq!(convert::<i16>(1.), i16::MAX);
    assert_eq!(convert::<i16>(-1.), i16::MIN);
    assert_eq!(convert::<u16>(0.), 32768);
    assert_eq!(convert::<f32>(1.), 1.);
}
