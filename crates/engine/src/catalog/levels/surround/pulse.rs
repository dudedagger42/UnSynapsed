//! Route through the user's own PulseAudio/PipeWire server. Only a sink's
//! verified monitor or an explicit input can be a source. Never request
//! the default input.
mod apps;
use super::{
    dsp::{Sink, Tap},
    *,
};
use pulseaudio::{
    AsPlaybackSource, Client, PlaybackStream, RecordStream,
    protocol::{
        self as p,
        stream::{BufferAttr, StreamFlags},
    },
};
use std::{ffi::CString, os::unix::net::UnixStream};
const RATE: u32 = 48000;
const TIMEOUT: Duration = Duration::from_secs(2);
const CHECK_AUDIO: &str = "Check the selected audio device and levels.";

// Do not expose Tokio's bare "deadline has elapsed" when the audio
// server stops responding, either during setup or while monitoring.
async fn audio_request<T, E: Into<anyhow::Error>>(
    limit: Duration,
    request: impl Future<Output = Result<T, E>>,
) -> Result<T> {
    tokio::time::timeout(limit, request)
        .await
        .map_err(|_| anyhow::Error::msg(CHECK_AUDIO))?
        .map_err(Into::into)
}

fn spec(channels: u8) -> p::SampleSpec {
    p::SampleSpec {
        format: p::SampleFormat::Float32Le,
        channels,
        sample_rate: RATE,
    }
}
fn flags() -> StreamFlags {
    StreamFlags {
        no_move: true,
        adjust_latency: true,
        ..Default::default()
    }
}
fn buffers(channels: u8) -> BufferAttr {
    let ms = RATE / 1000 * 4 * u32::from(channels);
    BufferAttr {
        max_length: ms * 120,
        target_length: ms * 30,
        minimum_request_length: ms * 5,
        fragment_size: ms * 10,
        ..Default::default()
    }
}
fn layout(map: &p::ChannelMap) -> p::ChannelMap {
    use p::ChannelPosition::*;
    let pair = |a, b| [a, b].iter().all(|ch| map.into_iter().any(|p| p == *ch));
    if pair(RearLeft, RearRight) && pair(FrontCenter, Lfe) {
        if pair(SideLeft, SideRight) {
            p::ChannelMap::new([
                FrontLeft,
                FrontRight,
                FrontCenter,
                Lfe,
                RearLeft,
                RearRight,
                SideLeft,
                SideRight,
            ])
        } else {
            p::ChannelMap::new([FrontLeft, FrontRight, FrontCenter, Lfe, RearLeft, RearRight])
        }
    } else if pair(RearLeft, RearRight) {
        p::ChannelMap::new([FrontLeft, FrontRight, RearLeft, RearRight])
    } else if pair(SideLeft, SideRight) {
        p::ChannelMap::new([FrontLeft, FrontRight, SideLeft, SideRight])
    } else {
        p::ChannelMap::stereo()
    }
}

async fn capture(
    client: &Client,
    input: &Source,
    bus: &Shared,
    taps: Vec<Tap>,
) -> Result<RecordStream> {
    let source = match input {
        Source::SelectedInput(name) => {
            let s = client
                .source_info_by_name(CString::new(name.as_str())?)
                .await?;
            ensure!(
                s.monitor_of_sink_index.is_none() && s.name.as_bytes() == name.as_bytes(),
                "The selected audio input changed."
            );
            s
        }
        Source::Microphone(mic) => {
            // Native PipeWire object serials and Pulse source indexes have
            // separate namespaces. Only use an index from Pulse itself.
            let s = match mic.index {
                Some(index) => client.source_info(index).await?,
                None => {
                    client
                        .source_info_by_name(CString::new(mic.name.as_str())?)
                        .await?
                }
            };
            ensure!(
                s.name.as_bytes() == mic.name.as_bytes() && s.monitor_of_sink_index.is_none(),
                "The microphone changed."
            );
            s
        }
        Source::Monitor(id) => {
            let output = client.sink_info_by_name(CString::new(id.as_str())?).await?;
            let index = output
                .monitor_source_index
                .context("No monitor on this output")?;
            let source = client.source_info(index).await?;
            ensure!(
                source.monitor_of_sink_index == Some(output.index)
                    && source.monitor_of_sink_name.as_ref() == Some(&output.name)
                    && output.monitor_source_name.as_ref() == Some(&source.name)
                    && output.name.as_bytes() == id.as_bytes(),
                "The playback monitor changed."
            );
            source
        }
    };
    let index = source.index;
    let channel_map = layout(&source.channel_map);
    let n = channel_map.num_channels();
    let params = p::RecordStreamParams {
        sample_spec: spec(n),
        channel_map,
        source_index: Some(index),
        flags: flags(),
        buffer_attr: buffers(n),
        ..Default::default()
    };
    let shared = bus.clone();
    let s = client
        .create_record_stream(params, move |data: &[u8]| {
            if shared.stopped() || !shared.opened.load(Ordering::Acquire) {
                return;
            }
            if !data.len().is_multiple_of(4 * usize::from(n)) {
                shared.fail();
                return;
            }
            for tap in &taps {
                tap.feed(data.len() / 4, usize::from(n), |i| {
                    f32::from_le_bytes(data[i * 4..i * 4 + 4].try_into().expect("full sample"))
                });
            }
        })
        .await?;
    ensure!(
        s.sink() == index && s.sample_spec() == &spec(n),
        "Monitor format changed"
    );
    Ok(s)
}
type Ready = Arc<std::sync::atomic::AtomicUsize>;
async fn output(
    client: &Client,
    id: &str,
    ready: Ready,
    mut sink: impl Render,
) -> Result<PlaybackStream> {
    let device = client.sink_info_by_name(CString::new(id)?).await?;
    ensure!(
        device.name.as_bytes() == id.as_bytes(),
        "The output was replaced"
    );
    let params = p::PlaybackStreamParams {
        sample_spec: spec(2),
        channel_map: p::ChannelMap::stereo(),
        sink_index: Some(device.index),
        // PulseAudio groups streams with equal IDs onto a single sink.
        // The speaker pair is clocked by two independent devices.
        sync_id: device.index,
        flags: flags(),
        buffer_attr: buffers(2),
        ..Default::default()
    };
    // The server can open an idle sink and accept the initial fill
    // seconds before it actually clocks samples. Prime with silence.
    let mut remaining = RATE as usize / 20;
    let cb = move |bytes: &mut [u8]| {
        if remaining > 0 {
            remaining = remaining.saturating_sub(bytes.len() / 8);
            if remaining == 0 {
                ready.fetch_add(1, Ordering::Release);
            }
        }
        let len = bytes.len() / 8 * 8;
        sink.render(len / 4, 2, |i, v| {
            bytes[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes())
        });
        len
    };
    let stream = client
        .create_playback_stream(params, cb.as_playback_source())
        .await?;
    ensure!(
        stream.sink() == device.index && stream.sample_spec() == &spec(2),
        "Speakers changed"
    );
    Ok(stream)
}
struct Streams {
    ready: Ready,
    outputs: Vec<PlaybackStream>,
    inputs: Vec<RecordStream>,
}
impl Streams {
    async fn open(client: &Client, devices: Endpoints, bus: &Shared, mode: Mode) -> Result<Self> {
        let taps = |enabled| {
            if devices.source.is_some() && enabled {
                Some(Tap::new(RATE))
            } else {
                None
            }
        };
        let ready = Ready::default();
        let front = taps(devices.front.is_some());
        let rear = taps(true);
        let a = if let Some(id) = devices.front {
            Some(
                output(
                    client,
                    &id,
                    ready.clone(),
                    Sink::new(bus.clone(), mode, RATE, false, front.clone()),
                )
                .await?,
            )
        } else {
            None
        };
        let b = output(
            client,
            &devices.rear,
            ready.clone(),
            Sink::new(bus.clone(), mode, RATE, true, rear.clone()),
        )
        .await?;
        let input = if let Some(id) = devices.source {
            Some(
                capture(
                    client,
                    &id,
                    bus,
                    [front, rear].into_iter().flatten().collect(),
                )
                .await?,
            )
        } else {
            None
        };
        Ok(Self {
            outputs: a.into_iter().chain([b]).collect(),
            inputs: input.into_iter().collect(),
            ready,
        })
    }
    async fn broadcast(
        client: &Client,
        wires: broadcast::Wiring,
        live: &broadcast::Live,
    ) -> Result<Self> {
        let ready = Ready::default();
        let mut inputs = vec![];
        let mut outputs = vec![];
        let mut sources = vec![Vec::new(); wires.outputs.len()];
        for (index, id) in &wires.inputs {
            let mut taps = vec![];
            for (dest, queue) in wires.outputs.iter().zip(&mut sources) {
                if dest.is_some() {
                    let tap = Tap::new(RATE);
                    taps.push(tap.clone());
                    queue.push((*index, tap));
                }
            }
            inputs.push(capture(client, id, &live.bus, taps).await?);
        }
        for (bus, (id, taps)) in wires.outputs.iter().zip(sources).enumerate() {
            if let Some(id) = id {
                outputs.push(
                    output(
                        client,
                        id,
                        ready.clone(),
                        broadcast::Mixdown::new(bus, live.clone(), taps, RATE),
                    )
                    .await?,
                );
            }
        }
        Ok(Self {
            outputs,
            inputs,
            ready,
        })
    }
    async fn check(&self) -> Result<()> {
        for s in &self.outputs {
            s.timing_info().await?;
        }
        for s in &self.inputs {
            s.timing_info().await?;
        }
        Ok(())
    }
}
fn connect() -> Result<Client> {
    let socket = UnixStream::connect(backend::socket()?)?;
    socket.set_read_timeout(Some(TIMEOUT))?;
    socket.set_write_timeout(Some(TIMEOUT))?;
    // Use the standard Pulse client configuration. PipeWire may use only
    // peer credentials. The native protocol always expects 256 bytes.
    let auth = pulseaudio::cookie_path_from_env().and_then(|file| {
        use std::io::Read;
        let mut f = std::fs::File::open(file).ok()?;
        let info = f.metadata().ok()?;
        let mut data = [0; 256];
        if !info.is_file() || info.len() != data.len() as u64 {
            return None;
        }
        f.read_exact(&mut data).ok()?;
        Some(data)
    });
    Ok(Client::new_unix(
        c"UnSynapsed",
        socket,
        Some(auth.unwrap_or([0; 256])),
    )?)
}
pub(super) fn spectrum(id: String, bus: &Shared, worker: &mut spectrum::Worker) -> Result<()> {
    let client = connect()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    let tap = Tap::new(RATE);
    let stream = runtime.block_on(audio_request(
        TIMEOUT,
        capture(&client, &Source::Monitor(id), bus, vec![tap.clone()]),
    ))?;
    worker.follow(&tap, || {
        runtime.block_on(audio_request(TIMEOUT, stream.timing_info()))?;
        Ok(())
    })
}
pub(super) fn play(devices: Endpoints, bus: Shared, mode: Mode) -> Result<()> {
    let client = connect()?;
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?
        .block_on(async {
            let streams =
                audio_request(TIMEOUT, Streams::open(&client, devices, &bus, mode)).await?;
            run(streams, bus, mode).await
        })
}

pub(super) fn broadcast(wires: broadcast::Wiring, live: broadcast::Live) -> Result<()> {
    let client = connect()?;
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?
        .block_on(async {
            let streams = audio_request(
                Duration::from_secs(6),
                Streams::broadcast(&client, wires, &live),
            )
            .await?;
            run(streams, live.bus, Mode::Live).await
        })
}

async fn run(streams: Streams, bus: Shared, mode: Mode) -> Result<()> {
    let priming = Instant::now();
    while !bus.stopped() && streams.ready.load(Ordering::Acquire) < streams.outputs.len() {
        ensure!(
            priming.elapsed() < Duration::from_secs(5),
            "The selected audio outputs did not start."
        );
        thread::park_timeout(Duration::from_millis(5));
    }
    if bus.stopped() {
        return Ok(());
    }
    bus.opened.store(true, Ordering::Release);
    let start = Instant::now();
    let mut checked = start;
    while !bus.stopped() && mode.duration().is_none_or(|end| start.elapsed() < end) {
        if checked.elapsed() >= Duration::from_secs(1) {
            audio_request(TIMEOUT, streams.check()).await?;
            checked = Instant::now();
        }
        thread::park_timeout(Duration::from_millis(20));
    }
    ensure!(
        !bus.failed.load(Ordering::Acquire),
        "Audio server returned an invalid block."
    );
    Ok(())
}
