use super::{
    dsp::{Sink, Tap},
    *,
};
use cpal::{
    Device, SampleFormat, Stream, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
fn playback(id: &str) -> Result<(Device, SampleFormat, StreamConfig)> {
    let mut endpoints = cpal::default_host()
        .output_devices()?
        .filter(|d| d.id().is_ok_and(|k| k.id() == id));
    let device = endpoints.next().context("Selected output disconnected")?;
    ensure!(
        endpoints.next().is_none() && device.supports_output(),
        "Ambiguous speaker route"
    );
    let caps = device.default_output_config()?;
    let config = caps.config();
    ensure!(
        (2..=8).contains(&config.channels) && (32000..=192000).contains(&config.sample_rate),
        "Use a stereo or multichannel speaker at 32 to 192 kHz."
    );
    Ok((device, caps.sample_format(), config))
}
fn output(id: &str, shared: &Shared, mode: Mode, rear: bool, tap: Option<Tap>) -> Result<Stream> {
    render_to(id, shared, |rate| {
        Sink::new(shared.clone(), mode, rate, rear, tap)
    })
}
fn render_to<R: Render>(
    id: &str,
    shared: &Shared,
    create: impl FnOnce(u32) -> R,
) -> Result<Stream> {
    let (device, format, config) = playback(id)?;
    let channels = usize::from(config.channels);
    let mut sink = create(config.sample_rate);
    let errors = shared.clone();
    macro_rules! open {
        ($ty:ty) => {
            device.build_output_stream(
                config,
                move |data: &mut [$ty], _| {
                    sink.render(data.len(), channels, |i, v| {
                        data[i] = <$ty as cpal::FromSample<f32>>::from_sample_(v)
                    });
                },
                move |_| errors.fail(),
                Some(Duration::from_secs(2)),
            )?
        };
    }
    Ok(match format {
        SampleFormat::F32 => open!(f32),
        SampleFormat::I16 => open!(i16),
        SampleFormat::I32 => open!(i32),
        SampleFormat::U16 => open!(u16),
        _ => bail!("Use a standard PCM or floating point speaker format."),
    })
}
fn microphone(id: &str) -> Result<(Device, SampleFormat, StreamConfig)> {
    let mut inputs = cpal::default_host()
        .input_devices()?
        .filter(|d| d.id().is_ok_and(|k| k.id() == id));
    let device = inputs
        .next()
        .context("Selected headset microphone disconnected")?;
    ensure!(
        inputs.next().is_none() && device.supports_input(),
        "Ambiguous microphone"
    );
    let caps = device.default_input_config()?;
    let config = caps.config();
    ensure!(
        (1..=2).contains(&config.channels) && (16000..=192000).contains(&config.sample_rate),
        "Use a mono or stereo microphone at 16 to 192 kHz."
    );
    Ok((device, caps.sample_format(), config))
}
fn monitor(input: &Source, shared: &Shared, front: bool) -> Result<(Stream, Option<Tap>, Tap)> {
    let (stream, mut taps) = fanout(input, shared, 1 + usize::from(front))?;
    let rear = taps.pop().context("Missing monitor tap")?;
    Ok((stream, taps.pop(), rear))
}
fn fanout(input: &Source, shared: &Shared, count: usize) -> Result<(Stream, Vec<Tap>)> {
    let (device, format, config) = match input {
        Source::Microphone(mic) => microphone(&mic.name)?,
        Source::SelectedInput(id) => microphone(id)?,
        Source::Monitor(id) => {
            // Only use a render-only endpoint. CPAL's WASAPI path opens it in
            // loopback mode. Core Audio uses a device tap, never an input stream
            // from a capture-capable device.
            let (device, format, config) = playback(id)?;
            ensure!(
                !device.supports_input(),
                "Select an output-only device as the signal source."
            );
            #[cfg(target_os = "macos")]
            ensure!(
                objc2::available!(macos = 14.2),
                "System audio routing requires macOS 14.2 or later."
            );
            (device, format, config)
        }
    };
    let channels = usize::from(config.channels);
    let outputs = (0..count)
        .map(|_| Tap::new(config.sample_rate))
        .collect::<Vec<_>>();
    let taps = outputs.clone();
    let session = shared.clone();
    let errors = shared.clone();
    macro_rules! open {
        ($ty:ty) => {
            device.build_input_stream(
                config,
                move |data: &[$ty], _| {
                    if session.stopped() || !session.opened.load(Ordering::Acquire) {
                        return;
                    }
                    for tap in &taps {
                        tap.feed(data.len(), channels, |i| {
                            <f32 as cpal::FromSample<$ty>>::from_sample_(data[i])
                        });
                    }
                },
                move |_| errors.fail(),
                Some(Duration::from_secs(2)),
            )?
        };
    }
    let s = match format {
        SampleFormat::F32 => open!(f32),
        SampleFormat::I16 => open!(i16),
        SampleFormat::I32 => open!(i32),
        SampleFormat::U16 => open!(u16),
        _ => bail!("Use a standard PCM or floating point playback source."),
    };
    Ok((s, outputs))
}
pub(super) fn play(devices: Endpoints, bus: Shared, mode: Mode) -> Result<()> {
    let (source, front, rear) = if let Some(id) = &devices.source {
        let (s, a, b) = monitor(id, &bus, devices.front.is_some())?;
        (Some(s), a, Some(b))
    } else {
        (None, None, None)
    };
    let a = devices
        .front
        .as_ref()
        .map(|id| output(id, &bus, mode, false, front))
        .transpose()?;
    let b = output(&devices.rear, &bus, mode, true, rear)?;
    if bus.stopped() {
        return Ok(());
    }
    if let Some(ref s) = source {
        s.play()?
    }
    if let Some(ref s) = a {
        s.play()?
    }
    b.play()?;
    bus.follow(mode)
}

pub(super) fn spectrum(id: String, bus: &Shared, worker: &mut spectrum::Worker) -> Result<()> {
    let (stream, _, tap) = monitor(&Source::Monitor(id), bus, false)?;
    stream.play()?;
    worker.follow(&tap, || Ok(()))
}

pub(super) fn broadcast(wires: broadcast::Wiring, live: broadcast::Live) -> Result<()> {
    let mut inputs = vec![];
    let mut outputs = vec![];
    let mut sources = vec![Vec::new(); wires.outputs.len()];
    let count = wires.outputs.iter().flatten().count();
    for (index, id) in &wires.inputs {
        if live.bus.stopped() {
            return Ok(());
        }
        let (stream, taps) = fanout(id, &live.bus, count)?;
        inputs.push(stream);
        for (bus, tap) in wires
            .outputs
            .iter()
            .enumerate()
            .filter_map(|(i, out)| out.as_ref().map(|_| i))
            .zip(taps)
        {
            sources[bus].push((*index, tap));
        }
    }
    for (bus, (id, taps)) in wires.outputs.iter().zip(sources).enumerate() {
        if let Some(id) = id {
            outputs.push(render_to(id, &live.bus, |rate| {
                broadcast::Mixdown::new(bus, live.clone(), taps, rate)
            })?);
        }
    }
    if live.bus.stopped() {
        return Ok(());
    }
    for stream in outputs.iter().chain(&inputs) {
        stream.play()?;
    }
    live.bus.follow(Mode::Live)
}
