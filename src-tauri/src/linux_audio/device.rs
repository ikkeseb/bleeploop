//! One JACK client owns a duplex graph cycle. A candidate runs silence until its routes and actual
//! quantum are known; only then does the host hand it the engine from the preceding run.
#[path = "../engine_io/fpu.rs"]
mod fpu;
#[cfg(test)]
mod endpoint_test;
mod jack;
mod pipewire;
#[cfg(test)]
mod private_test;

use std::cell::Cell;
use std::collections::{BTreeMap, HashSet};
use std::ffi::{c_int, c_uint, c_void, CString};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicU8, Ordering::*};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use jack::{check, Client, Port, RawClient, INPUT, OUTPUT, PHYSICAL};
use lf_engine::{Engine, ProcessContext, SLOT_COUNT};
use rtrb::{Consumer, Producer, RingBuffer};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum InputPick {
    Mono(u32),
    Pair([u32; 2]),
}
impl InputPick {
    pub fn sides(self) -> [u32; 2] {
        match self {
            Self::Mono(c) => [c, c],
            Self::Pair(c) => c,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", from = "RequestWire")]
pub struct DeviceRequest {
    pub backend: String,
    pub input: Option<String>,
    pub output: Option<String>,
    pub input_channels: [Option<InputPick>; SLOT_COUNT],
    pub buffer: Option<u32>,
    pub sample_rate: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RequestWire {
    backend: String,
    input: Option<String>,
    output: Option<String>,
    input_channels: Option<[Option<InputPick>; SLOT_COUNT]>,
    input_channel: Option<u32>,
    buffer: Option<u32>,
    sample_rate: Option<u32>,
}

impl From<RequestWire> for DeviceRequest {
    fn from(w: RequestWire) -> Self {
        Self {
            backend: w.backend,
            input: w.input,
            output: w.output,
            input_channels: w
                .input_channels
                .unwrap_or([w.input_channel.map(InputPick::Mono); SLOT_COUNT]),
            buffer: w.buffer,
            sample_rate: w.sample_rate,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceStatus {
    pub backend: String,
    pub sample_rate: u32,
    pub block: u32,
    pub input_name: String,
    pub output_name: String,
    pub input_open: bool,
    pub input_channels: [InputPick; SLOT_COUNT],
    pub input_requests: [Option<InputPick>; SLOT_COUNT],
    pub align_frames: i64,
    pub input_frames: i64,
    #[serde(default)]
    pub xruns: u64,
    #[serde(default)]
    pub missing_frames: u64,
}

#[derive(Debug, Serialize)]
pub struct Endpoint {
    pub id: String,
    pub name: String,
    pub channels: u32,
}

struct Group {
    info: Endpoint,
    ports: Vec<CString>,
    physical: bool,
}

// A capture endpoint is a source's `capture_*` ports, hardware or virtual, and a playback endpoint a
// sink's `playback_*` ports. pipewire-jack names an app's streams `output_*`/`input_*` and a sink's
// monitor `monitor_*`: those are never endpoints. Named JACK clients and their port names survive
// enumeration changes; server-assigned numeric IDs do not.
fn groups(client: &Client, capture: bool) -> Vec<Group> {
    let direction = if capture { OUTPUT } else { INPUT };
    let physical: HashSet<_> = client.names(direction | PHYSICAL).into_iter().collect();
    group_ports(client.names(direction), &physical, capture)
}

fn group_ports(ports: Vec<CString>, physical: &HashSet<CString>, capture: bool) -> Vec<Group> {
    let prefix = if capture { "capture_" } else { "playback_" };
    let mut groups = BTreeMap::new();
    for port in ports {
        let Ok(full_name) = port.to_str() else {
            continue;
        };
        let Some((owner, channel)) = full_name.split_once(':') else {
            continue;
        };
        if owner.starts_with("BleepLoop") || !channel.starts_with(prefix) {
            continue;
        }
        let group = groups.entry(owner.to_owned()).or_insert_with(|| Group {
            info: Endpoint {
                id: owner.to_owned(),
                name: owner.to_owned(),
                channels: 0,
            },
            ports: Vec::new(),
            physical: false,
        });
        group.physical |= physical.contains(&port);
        group.info.channels += 1;
        group.ports.push(port);
    }
    let mut result: Vec<_> = groups.into_values().collect();
    for group in &mut result {
        // Keep numeric channels in numeric order and the front stereo pair first on surround ports.
        group.ports.sort_by_cached_key(|name| {
            let name = name.to_string_lossy();
            let ch = name.split_once(':').map_or(name.as_ref(), |(_, ch)| ch);
            let suffix = ch.rsplit(['_', '-']).next().unwrap_or(ch);
            let order = match suffix {
                "FL" => 0,
                "FR" => 1,
                _ => suffix.parse::<u32>().unwrap_or(u32::MAX),
            };
            (order, ch.to_owned())
        });
    }
    result.sort_by_key(|group| !group.physical);
    result
}

/// An explicit id resolves only among the listed groups, so a listing and an open agree. Without
/// one, the first listed group that is not a webcam (physical ones come first); `avoid` runs only
/// then, since only that pick needs it.
fn selected(
    groups: Vec<Group>,
    id: &Option<String>,
    side: &str,
    avoid: impl FnOnce() -> HashSet<String>,
) -> Result<Option<Group>, String> {
    if let Some(id) = id {
        return groups
            .into_iter()
            .find(|g| g.info.id == *id)
            .map(Some)
            .ok_or_else(|| format!("JACK {side} endpoint {id:?} is unavailable"));
    }
    if groups.is_empty() {
        return Ok(None);
    }
    let avoid = avoid();
    Ok(groups.into_iter().find(|g| !avoid.contains(&g.info.id)))
}

fn endpoints(capture: bool) -> Result<Vec<Endpoint>, String> {
    let client = Client::open(c"BleepLoop-enumerate")?;
    Ok(groups(&client, capture)
        .into_iter()
        .map(|g| g.info)
        .collect())
}
pub fn list_inputs() -> Result<Vec<Endpoint>, String> {
    endpoints(true)
}
pub fn list_outputs() -> Result<Vec<Endpoint>, String> {
    endpoints(false)
}

fn channels(count: usize, asks: [Option<InputPick>; SLOT_COUNT]) -> [InputPick; SLOT_COUNT] {
    let auto = InputPick::Mono(u32::from(count >= 2));
    asks.map(|ask| {
        ask.filter(|p| p.sides().iter().all(|&n| (n as usize) < count))
            .unwrap_or(auto)
    })
}

const RT_CHUNK: usize = 512;
const MAX_PORTS: usize = 256;
type EngineAt = (Box<Engine>, i64);
struct Signals {
    input: Vec<*mut Port>,
    output: Vec<*mut Port>,
    // Four u8 channel indices, swapped together between blocks.
    picks: AtomicU32,
    peak: [[AtomicU32; 2]; SLOT_COUNT],
    capture_latency: AtomicU32,
    playback_latency: AtomicU32,
    rate: AtomicU32,
    prepared_rate: AtomicU32,
    rate_period: AtomicU64,
    rate_changes: AtomicU64,
    block: AtomicU32,
    xrun: AtomicBool,
    xruns: AtomicU64,
    missing_frames: AtomicU64,
    fault: AtomicU8,
    graph_changed: AtomicBool,
    epoch: Instant,
    periods: AtomicU64,
    latency_dirty: AtomicBool,
    stamp: BlockStamp,
}
/// The block clock: the frame of the block whose callback entered last and when (µs since `epoch`),
/// written by the callback under a sequence count that is odd while it writes.
#[derive(Default)]
struct BlockStamp {
    seq: AtomicU64,
    frame: AtomicI64,
    us: AtomicU64,
}
impl BlockStamp {
    /// The last stamp, `None` before the first callback. A read that meets a write under way retries,
    /// with `by` until then only (`None` once it passed): a callback descheduled mid-write never holds
    /// a reader with a deadline past it.
    fn read(&self, by: Option<Instant>) -> Option<(i64, u64)> {
        loop {
            let before = self.seq.load(SeqCst);
            if before == 0 {
                return None;
            }
            let frame = self.frame.load(SeqCst);
            let us = self.us.load(SeqCst);
            if before % 2 == 0 && before == self.seq.load(SeqCst) {
                return Some((frame, us));
            }
            if by.is_some_and(|by| Instant::now() >= by) {
                return None;
            }
            std::hint::spin_loop();
        }
    }
}
/// Readiness's view of provisional rate changes: the period count at linking, and the change count
/// its last period check was made under.
#[derive(Clone, Copy)]
struct RateWatch {
    linked: u64,
    seen: u64,
}
impl Signals {
    fn picks(&self, picks: [InputPick; SLOT_COUNT]) {
        let [a, b] = picks.map(InputPick::sides);
        self.picks.store(
            u32::from_ne_bytes([a[0] as u8, a[1] as u8, b[0] as u8, b[1] as u8]),
            Release,
        );
    }
    fn fail(&self, code: u8) {
        let _ = self.fault.compare_exchange(0, code, Release, Relaxed);
    }
    fn rate_watch(&self, linked: u64) -> RateWatch {
        RateWatch {
            linked,
            seen: self.rate_changes.load(SeqCst),
        }
    }
    /// Three periods since the later of linking and the last rate change. The change count is read
    /// before `rate_period`, which changed_rate stores before it counts, so the base is never older
    /// than the change recorded in `seen`.
    fn rate_settled(&self, watch: &Cell<RateWatch>) -> bool {
        let seen = self.rate_changes.load(SeqCst);
        let linked = watch.get().linked;
        watch.set(RateWatch { linked, seen });
        let base = linked.max(self.rate_period.load(Acquire));
        self.block.load(Acquire) > 0 && self.periods.load(Acquire).wrapping_sub(base) >= 3
    }
    /// Pins the rate the settled periods ran at, or `None` when a change landed after the last
    /// period check: the caller then waits three periods at the new rate. Pairs with changed_rate,
    /// which counts a change before it publishes the rate and reads `prepared_rate` after: a change
    /// either shows in the count read here, or finds the pin and faults the device.
    fn pin_rate(&self, watch: &Cell<RateWatch>) -> Option<u32> {
        let rate = self.rate.load(SeqCst);
        self.prepared_rate.store(rate, SeqCst);
        if self.rate_changes.load(SeqCst) != watch.get().seen {
            self.prepared_rate.store(0, SeqCst);
            return None;
        }
        Some(rate)
    }
    fn failure(&self) -> Option<&'static str> {
        match self.fault.load(Acquire) {
            0 => None,
            1 => Some("The JACK server stopped"),
            2 => Some("The JACK sample rate changed; reopen the device"),
            3 => Some("JACK supplied an invalid audio buffer"),
            4 => Some("A selected JACK port was disconnected"),
            _ => Some("The audio engine failed during a JACK callback"),
        }
    }
}

// The callback state is held through a raw owner pointer while JACK can borrow it. A Box must not
// create a competing &mut to a live callback. Closing the client joins JACK before reclaiming it.
struct Callback {
    client: *mut RawClient,
    signals: *const Signals,
    incoming: Consumer<EngineAt>,
    engine: Option<EngineAt>,
    expected_device: Option<u32>,
    capture_last_period: bool,
    panic: Option<Box<dyn std::any::Any + Send>>,
    left: [f32; RT_CHUNK],
    right: [f32; RT_CHUNK],
}
struct Run {
    client: Option<Client>,
    callback: NonNull<Callback>,
    signals: Arc<Signals>,
    sender: Producer<EngineAt>,
    links: Vec<(*mut Port, CString)>,
    input_id: Option<String>,
    output_id: String,
}
// JACK permits client operations from different control threads. Run has one non-RT owner under
// the host mutex; process alone touches Callback until client_close has joined all callbacks.
unsafe impl Send for Run {}

impl Run {
    fn close(&mut self) {
        drop(self.client.take());
    }
    fn refresh_latencies(&self) {
        self.signals.latency_dirty.store(false, Release);
        if self.signals.failure().is_some() {
            return;
        }
        // Notify the graph off the audio thread. Some backends deliver the resulting callback
        // asynchronously; query the connected ranges now, and that callback will publish its update.
        unsafe {
            jack::jack_recompute_total_latencies(self.client.as_ref().unwrap().raw());
        }
        for mode in [0, 1] {
            read_latency(&self.signals, mode);
        }
    }
    fn routes_connected(&self) -> bool {
        self.links
            .iter()
            .all(|(ours, peer)| unsafe { jack::jack_port_connected_to(*ours, peer.as_ptr()) != 0 })
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        self.close();
        unsafe {
            drop(Box::from_raw(self.callback.as_ptr()));
        }
    }
}

pub struct Prepared {
    requested_quantum: Option<u32>,
    run: Run,
    status: DeviceStatus,
}
pub struct Device {
    run: Run,
    status: DeviceStatus,
}

impl Prepared {
    pub fn new(request: &DeviceRequest) -> Result<Self, String> {
        if request.backend != "Jack" {
            return Err(format!(
                "Linux audio requires JACK, got {:?}",
                request.backend
            ));
        }
        if request.buffer == Some(0) {
            return Err("A JACK buffer must contain at least one frame".into());
        }
        let client = Client::open(c"BleepLoop")?;
        let raw = client.raw();
        // A webcam's mic is listed but never the default input; with no other source the device
        // opens output-only.
        let input = selected(
            groups(&client, true),
            &request.input,
            "capture",
            pipewire::webcams,
        )?;
        let output = selected(
            groups(&client, false),
            &request.output,
            "playback",
            HashSet::new,
        )?
        .ok_or(
            "No JACK playback endpoint found. Select an available output in Audio Settings.",
        )?;
        let input_id = input.as_ref().map(|g| g.info.id.clone());
        let output_id = output.info.id.clone();
        let input_name = input
            .as_ref()
            .map_or_else(String::new, |g| g.info.name.clone());
        let mut links = Vec::new();
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        for peer in input.into_iter().flat_map(|g| g.ports) {
            if inputs.len() == MAX_PORTS {
                return Err(format!("JACK input exceeds {MAX_PORTS} channels"));
            }
            let name = CString::new(format!("in_{}", inputs.len() + 1)).unwrap();
            let ours = client.register(&name, INPUT)?;
            inputs.push(ours);
            links.push((ours, peer));
        }
        for (name, peer) in [c"out_L", c"out_R"].into_iter().zip(output.ports) {
            let ours = client.register(name, OUTPUT)?;
            outputs.push(ours);
            links.push((ours, peer));
        }
        let input_count = inputs.len();
        let picks = channels(input_count, request.input_channels);
        let signals = Arc::new(Signals {
            input: inputs,
            output: outputs,
            picks: 0.into(),
            peak: Default::default(),
            capture_latency: 0.into(),
            playback_latency: 0.into(),
            rate: unsafe { jack::jack_get_sample_rate(raw) }.into(),
            prepared_rate: 0.into(),
            rate_period: 0.into(),
            rate_changes: 0.into(),
            block: 0.into(),
            xrun: false.into(),
            xruns: 0.into(),
            missing_frames: 0.into(),
            fault: 0.into(),
            graph_changed: false.into(),
            epoch: Instant::now(),
            periods: 0.into(),
            latency_dirty: true.into(),
            stamp: BlockStamp::default(),
        });
        signals.picks(picks);
        let (sender, incoming) = RingBuffer::new(1);
        let shared = Arc::as_ptr(&signals).cast_mut().cast::<c_void>();
        let callback = NonNull::from(Box::leak(Box::new(Callback {
            client: raw,
            signals: Arc::as_ptr(&signals),
            incoming,
            engine: None,
            expected_device: None,
            capture_last_period: false,
            panic: None,
            left: [0.0; RT_CHUNK],
            right: [0.0; RT_CHUNK],
        })));
        let run = Run {
            client: Some(client),
            callback,
            signals,
            sender,
            links,
            input_id,
            output_id,
        };
        unsafe {
            check(
                "JACK process callback",
                jack::jack_set_process_callback(raw, process, callback.as_ptr().cast()),
            )?;
            check(
                "JACK xrun callback",
                jack::jack_set_xrun_callback(raw, xrun, shared),
            )?;
            check(
                "JACK rate callback",
                jack::jack_set_sample_rate_callback(raw, changed_rate, shared),
            )?;
            check(
                "JACK latency callback",
                jack::jack_set_latency_callback(raw, latency, shared),
            )?;
            check(
                "JACK graph callback",
                jack::jack_set_port_connect_callback(raw, changed_graph, shared),
            )?;
            jack::jack_on_shutdown(raw, shutdown, shared);
            check("Activating JACK", jack::jack_activate(raw))?;
        }
        let client = run.client.as_ref().unwrap();
        for (index, (ours, peer)) in run.links.iter().enumerate() {
            client.link(*ours, peer, index < input_count)?;
        }
        // A newly activated PipeWire client can render silence at the provisional rate before
        // its links join the driver at the graph rate. Wait until links connect, then require
        // three callback periods after the later of link connection and the last provisional rate
        // change before pinning the graph rate; a change landing between that count and the pin
        // starts the wait again.
        wait_ready(
            &run,
            || run.routes_connected(),
            "JACK did not connect the requested audio routes",
        )?;
        let watch = Cell::new(run.signals.rate_watch(run.signals.periods.load(Acquire)));
        let rate = loop {
            wait_ready(
                &run,
                || run.routes_connected() && run.signals.rate_settled(&watch),
                "JACK did not start the requested audio routes",
            )?;
            if let Some(rate) = run.signals.pin_rate(&watch) {
                break rate;
            }
        };
        if !(8000..=192000).contains(&rate) {
            return Err(format!("Unsupported JACK sample rate: {rate} Hz"));
        }
        if request.sample_rate.is_some_and(|r| r != rate) {
            return Err(format!("JACK is running at {rate} Hz. Change the server rate or choose the server default."));
        }
        let status = DeviceStatus {
            backend: "Jack".into(),
            sample_rate: rate,
            block: run.signals.block.load(Acquire),
            input_name,
            output_name: output.info.name,
            input_open: input_count > 0,
            input_channels: picks,
            input_requests: request.input_channels,
            align_frames: 0,
            input_frames: 0,
            xruns: 0,
            missing_frames: 0,
        };
        Ok(Self {
            run,
            status,
            requested_quantum: None,
        })
    }

    /// Called only after the host has accepted a possible sample-rate change. PipeWire can pin
    /// this client node to the chosen quantum even if a different node currently supplies it.
    pub fn request_buffer(&mut self, buffer: Option<u32>) -> Result<(), String> {
        if let Some(buffer) = buffer {
            check("Changing the JACK graph buffer", unsafe {
                jack::jack_set_buffer_size(self.run.client.as_ref().unwrap().raw(), buffer)
            })?;
        }
        self.requested_quantum = buffer;
        Ok(())
    }
    /// The previous client is gone. Read callbacks from the graph now running, including when
    /// releasing a smaller PipeWire node request allows the graph to resume its own period.
    pub fn settle(&self) -> Result<(), String> {
        let s = &self.run.signals;
        let since = s.periods.load(Acquire);
        wait_ready(
            &self.run,
            || {
                s.periods.load(Acquire).wrapping_sub(since) >= 3
                    && self
                        .requested_quantum
                        .is_none_or(|q| q == s.block.load(Acquire))
            },
            &format!(
                "JACK did not settle at the requested buffer ({:?})",
                self.requested_quantum
            ),
        )?;
        self.run.refresh_latencies();
        Ok(())
    }

    pub fn rate(&self) -> u32 {
        self.status.sample_rate
    }
    pub fn start(
        mut self,
        engine: Box<Engine>,
        first_frame: i64,
    ) -> Result<Device, (String, Box<Engine>)> {
        if let Some(why) = self.run.signals.failure() {
            return Err((why.into(), engine));
        }
        if engine.config().sample_rate != self.rate() || engine.config().max_block == 0 {
            return Err((
                "Engine and JACK device configurations disagree".into(),
                engine,
            ));
        }
        if !self.run.routes_connected() {
            return Err((
                "A JACK route disappeared during device switching".into(),
                engine,
            ));
        }
        self.run.sender.push((engine, first_frame)).map_err(
            |rtrb::PushError::Full((engine, _))| {
                ("The JACK client already owns an engine".into(), engine)
            },
        )?;
        Ok(Device {
            run: self.run,
            status: self.status,
        })
    }
}

fn wait_ready(run: &Run, ready: impl Fn() -> bool, timeout: &str) -> Result<(), String> {
    let started = Instant::now();
    loop {
        if let Some(why) = run.signals.failure() {
            return Err(why.into());
        }
        if ready() {
            return Ok(());
        }
        let rate = u64::from(run.signals.rate.load(Acquire));
        let block = u64::from(run.signals.block.load(Acquire));
        let min_four_periods = if rate > 0 && block > 0 {
            Duration::from_millis((block * 4 * 1000 / rate).saturating_add(500)).min(Duration::from_secs(10))
        } else {
            Duration::ZERO
        };
        let bound = Duration::from_secs(2).max(min_four_periods);
        if started.elapsed() >= bound {
            return Err(timeout.into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

impl Device {
    /// Pinning an already-selected default to its explicit endpoint is only a preference change.
    /// Going back to a default still resolves the graph again; releasing our buffer request must
    /// retire the client that owns it.
    pub fn can_keep(&self, old: &DeviceRequest, new: &DeviceRequest) -> bool {
        old.backend == new.backend
            && old.input_channels == new.input_channels
            && old.sample_rate == new.sample_rate
            && (old.input == new.input || new.input.is_some() && new.input == self.run.input_id)
            && (old.output == new.output || new.output.as_ref() == Some(&self.run.output_id))
            && old.buffer == new.buffer
            && new
                .buffer
                .is_none_or(|q| q == self.run.signals.block.load(Acquire))
    }
    pub fn stop(mut self) -> (Box<Engine>, i64, bool) {
        self.run.close();
        // No callbacks can reach this allocation after close.
        let cb = unsafe { self.run.callback.as_mut() };
        let (engine, frame) = cb
            .engine
            .take()
            .or_else(|| cb.incoming.pop().ok())
            .expect("a started device owns its engine");
        (engine, frame, cb.panic.is_some())
    }
    pub fn status(&self) -> DeviceStatus {
        let s = &self.run.signals;
        if s.latency_dirty.load(Acquire) {
            self.run.refresh_latencies();
        }
        let mut status = self.status.clone();
        status.block = s.block.load(Acquire);
        status.xruns = s.xruns.load(Relaxed);
        status.missing_frames = s.missing_frames.load(Relaxed);
        status.input_frames = i64::from(s.capture_latency.load(Relaxed));
        status.align_frames = status.input_frames + i64::from(s.playback_latency.load(Relaxed));
        status
    }
    pub fn fault(&self) -> Option<&'static str> {
        let s = &self.run.signals;
        if s.failure().is_none()
            && s.graph_changed.swap(false, AcqRel)
            && !self.run.routes_connected()
        {
            s.fail(4);
        }
        s.failure()
    }
    pub fn set_channel(&mut self, slot: usize, request: Option<InputPick>) -> Result<(), String> {
        if slot >= SLOT_COUNT {
            return Err(format!("Invalid JACK input slot {slot}"));
        }
        let count = self.run.signals.input.len();
        if let Some(n) = request
            .into_iter()
            .flat_map(|p| p.sides())
            .find(|&n| n as usize >= count)
        {
            return Err(format!(
                "Input channel {} is unavailable ({count} channels)",
                u64::from(n) + 1
            ));
        }
        self.status.input_requests[slot] = request;
        self.status.input_channels = channels(count, self.status.input_requests);
        self.run.signals.picks(self.status.input_channels);
        Ok(())
    }
    pub fn meter(&self) -> ([[f32; 2]; SLOT_COUNT], [bool; SLOT_COUNT]) {
        let peak = self
            .run
            .signals
            .peak
            .each_ref()
            .map(|p| p.each_ref().map(|v| f32::from_bits(v.swap(0, Relaxed))));
        (peak, peak.map(|p| p[0] >= 1.0 || p[1] >= 1.0))
    }
    pub fn anchor(&self) -> Option<(i64, f64)> {
        let s = &self.run.signals;
        let (frame, us) = s.stamp.read(None)?;
        let elapsed = s.epoch.elapsed().saturating_sub(Duration::from_micros(us));
        let at = SystemTime::now()
            .checked_sub(elapsed)?
            .duration_since(UNIX_EPOCH)
            .ok()?;
        Some((frame, at.as_secs_f64() * 1000.))
    }
    /// The block clock's frame ([`Self::anchor`]'s), its read given up at `by`: `None` before the first
    /// callback, or once `by` passed while a callback was mid-stamp.
    pub fn stamp_by(&self, by: Instant) -> Option<i64> {
        self.run.signals.stamp.read(Some(by)).map(|(frame, _)| frame)
    }
}

// All notification callbacks use only the immutable Signals address; JACK can run them alongside
// process. Its latency callback propagates the undelayed monitor path to the opposite port set.
extern "C" fn shutdown(arg: *mut c_void) {
    unsafe { &*arg.cast::<Signals>() }.fail(1);
}
extern "C" fn xrun(arg: *mut c_void) -> c_int {
    let signals = unsafe { &*arg.cast::<Signals>() };
    signals.xruns.fetch_add(1, Relaxed);
    signals.xrun.store(true, Release);
    0
}
extern "C" fn changed_graph(_: u32, _: u32, _: c_int, arg: *mut c_void) {
    let s = unsafe { &*arg.cast::<Signals>() };
    s.graph_changed.store(true, Release);
    s.latency_dirty.store(true, Release);
}
extern "C" fn changed_rate(rate: u32, arg: *mut c_void) -> c_int {
    let s = unsafe { &*arg.cast::<Signals>() };
    // This callback alone writes `rate`. Record the period, then count the change, then publish
    // the rate: readiness that reads the new rate also reads the count (see Signals::pin_rate).
    if s.rate.load(SeqCst) != rate {
        s.rate_period.store(s.periods.load(Acquire), SeqCst);
        s.rate_changes.fetch_add(1, SeqCst);
    }
    s.rate.store(rate, SeqCst);
    let prepared = s.prepared_rate.load(SeqCst);
    if prepared != 0 && prepared != rate {
        s.fail(2);
    }
    0
}
extern "C" fn latency(mode: c_uint, arg: *mut c_void) {
    let s = unsafe { &*arg.cast::<Signals>() };
    let mut range = read_latency(s, mode);
    let to = if mode == 0 { &s.output } else { &s.input };
    for &port in to {
        unsafe { jack::jack_port_set_latency_range(port, mode, &mut range) };
    }
}
fn read_latency(s: &Signals, mode: c_uint) -> jack::Latency {
    let (from, store) = if mode == 0 {
        (&s.input, &s.capture_latency)
    } else {
        (&s.output, &s.playback_latency)
    };
    let mut range = jack::Latency {
        min: u32::MAX,
        max: 0,
    };
    for &port in from {
        let mut r = jack::Latency::default();
        unsafe { jack::jack_port_get_latency_range(port, mode, &mut r) };
        range.min = range.min.min(r.min);
        range.max = range.max.max(r.max);
    }
    if from.is_empty() {
        range.min = 0;
    }
    store.store(range.max, Relaxed);
    range
}

// The app panic hook skips formatting and logging while the JACK thread owns the engine.
thread_local! { static IN_CALLBACK: Cell<bool> = const { Cell::new(false) }; }

pub(crate) fn in_rt_callback() -> bool {
    IN_CALLBACK.get()
}

struct RtSection;
impl Drop for RtSection {
    fn drop(&mut self) {
        IN_CALLBACK.set(false);
    }
}

fn period_gap(
    clock_gap: bool,
    graph_report: bool,
    has_capture: bool,
    previous_capture: bool,
) -> (bool, lf_engine::engine::CaptureActivity) {
    let graph_capture = graph_report && has_capture;
    let missed = clock_gap || (graph_capture && previous_capture);
    (
        missed,
        lf_engine::engine::CaptureActivity::new(graph_capture && !missed),
    )
}

extern "C" fn process(frames: u32, arg: *mut c_void) -> c_int {
    IN_CALLBACK.set(true);
    let _rt = RtSection;
    // JACK serializes process for this client. The control thread joins it before touching Callback.
    let cb = unsafe { &mut *arg.cast::<Callback>() };
    let s = unsafe { &*cb.signals };
    let n = frames as usize;
    if n == 0 || n > isize::MAX as usize / size_of::<f32>() {
        s.fail(3);
        return -1;
    }
    let mut out = [std::ptr::null_mut::<f32>(); 2];
    for (buf, &port) in out.iter_mut().zip(&s.output) {
        *buf = unsafe { jack::jack_port_get_buffer(port, frames) }.cast();
        if buf.is_null() || !buf.is_aligned() {
            s.fail(3);
            return -1;
        }
    }
    let stereo = s.output.len() == 2;
    if stereo && out[0].addr().abs_diff(out[1].addr()) < n * size_of::<f32>() {
        s.fail(3);
        return -1;
    }
    if s.block.swap(frames, AcqRel) != frames {
        s.latency_dirty.store(true, Release);
    }
    s.periods.fetch_add(1, Release);
    if cb.engine.is_none() {
        cb.engine = cb.incoming.pop().ok();
    }
    let Some((engine, next_frame)) = cb.engine.as_mut().filter(|_| s.failure().is_none()) else {
        for buf in out.into_iter().take(s.output.len()) {
            unsafe { buf.write_bytes(0, n) };
        }
        return 0;
    };
    let _mode = fpu::DenormalsOff::new();
    let device_frame = unsafe { jack::jack_last_frame_time(cb.client) };
    let gap = cb
        .expected_device
        .map_or(0, |expected| device_frame.wrapping_sub(expected));
    // A backward jump is a discontinuity, not four billion missing frames. Keep engine time monotonic.
    let frame = *next_frame
        + if gap <= i32::MAX as u32 {
            i64::from(gap)
        } else {
            0
        };
    if gap > 0 && gap <= i32::MAX as u32 {
        s.missing_frames.fetch_add(u64::from(gap), Relaxed);
    }
    cb.expected_device = Some(device_frame.wrapping_add(frames));
    // PipeWire's JACK notification follows the graph driver's xrun counter, even when this
    // client delivered every frame. Keep the graph diagnostic independently. A break in our own
    // clock always damages a take. A graph report can damage external input on either side of
    // this boundary, including a live gate opening or finishing its ramp within either period.
    let (missed, mut activity) = period_gap(
        gap != 0,
        s.xrun.swap(false, AcqRel),
        !s.input.is_empty(),
        cb.capture_last_period,
    );
    s.stamp.seq.fetch_add(1, SeqCst);
    s.stamp.frame.store(frame, SeqCst);
    s.stamp.us
        .store(s.epoch.elapsed().as_micros() as u64, SeqCst);
    s.stamp.seq.fetch_add(1, SeqCst);
    let mut input = [std::ptr::null::<f32>(); 4];
    let picks = s.picks.load(Acquire).to_ne_bytes();
    // Both slots on the same ports, side for side: the engine passes their dry input once.
    engine.set_shared_input(picks[..2] == picks[2..]);
    for (buf, pick) in input.iter_mut().zip(picks) {
        if let Some(&port) = s.input.get(usize::from(pick)) {
            *buf = unsafe { jack::jack_port_get_buffer(port, frames) }.cast();
            // Identical input/output buffers work in-place one chunk at a time. A partial
            // overlap could overwrite a later chunk before the engine reads it.
            if buf.is_null()
                || !buf.is_aligned()
                || out[..s.output.len()].iter().any(|&dst| {
                    let offset = dst.addr().abs_diff(buf.addr());
                    offset != 0 && offset < n * size_of::<f32>()
                })
            {
                s.fail(3);
                return -1;
            }
        }
    }
    let in_latency = i64::from(s.capture_latency.load(Relaxed));
    let align_frames = in_latency + i64::from(s.playback_latency.load(Relaxed));
    let step = RT_CHUNK.min(engine.config().max_block);
    let silence = [0.0; RT_CHUNK];
    let mut peaks = [0.0f32; 4];
    // Render into private scratch before writing JACK output. JACK may reuse an input buffer for
    // output, or two input ports may share a buffer. No JACK output is borrowed as a Rust reference.
    let rendered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        for start in (0..n).step_by(step) {
            let len = step.min(n - start);
            let samples = input.map(|ptr| {
                if ptr.is_null() {
                    &silence[..len]
                } else {
                    unsafe { std::slice::from_raw_parts(ptr.add(start), len) }
                }
            });
            for (peak, samples) in peaks.iter_mut().zip(samples) {
                *peak = samples.iter().fold(*peak, |p, &x| p.max(x.abs()));
            }
            let ctx = ProcessContext {
                frame: frame + start as i64,
                xrun: missed && start == 0,
                damaged: false,
                input_frames: in_latency,
                align_frames,
            };
            engine.process_inputs_observed(
                &ctx,
                [[samples[0], samples[1]], [samples[2], samples[3]]],
                &mut cb.left[..len],
                &mut cb.right[..len],
                &mut activity,
            );
            // A mono sink gets a centre-preserving fold; JACK audio samples are normalized floats.
            for i in 0..len {
                let limit = |x: f32| {
                    if x.is_finite() {
                        x.clamp(-1.0, 1.0)
                    } else {
                        0.0
                    }
                };
                unsafe {
                    if stereo {
                        out[0].add(start + i).write(limit(cb.left[i]));
                        out[1].add(start + i).write(limit(cb.right[i]));
                    } else {
                        out[0]
                            .add(start + i)
                            .write(limit(0.5 * (cb.left[i] + cb.right[i])));
                    }
                }
            }
        }
    }));
    if let Err(payload) = rendered {
        cb.panic = Some(payload);
        for buf in out.into_iter().take(s.output.len()) {
            unsafe { buf.write_bytes(0, n) };
        }
        s.fail(5);
        return 0;
    }
    for (value, peak) in s.peak.iter().flatten().zip(peaks) {
        value.fetch_max(peak.min(f32::MAX).to_bits(), Relaxed);
    }
    cb.capture_last_period = activity.routed;
    *next_frame = frame + n as i64;
    0
}

/// Readiness against a provisional rate change, stepped by hand: the JACK rate notification can land
/// between readiness counting its three periods and pinning the rate.
#[cfg(test)]
mod rate_test {
    use super::*;

    fn signals(rate: u32) -> Signals {
        Signals {
            input: Vec::new(),
            output: Vec::new(),
            picks: 0.into(),
            peak: Default::default(),
            capture_latency: 0.into(),
            playback_latency: 0.into(),
            rate: rate.into(),
            prepared_rate: 0.into(),
            rate_period: 0.into(),
            rate_changes: 0.into(),
            block: 256.into(),
            xrun: false.into(),
            xruns: 0.into(),
            missing_frames: 0.into(),
            fault: 0.into(),
            graph_changed: false.into(),
            epoch: Instant::now(),
            periods: 0.into(),
            latency_dirty: false.into(),
            stamp: BlockStamp::default(),
        }
    }
    fn notify_rate(s: &Signals, rate: u32) {
        changed_rate(rate, std::ptr::from_ref(s).cast_mut().cast());
    }
    fn run_periods(s: &Signals, n: u64) {
        s.periods.fetch_add(n, Release);
    }

    #[test]
    fn a_rate_change_between_readiness_and_the_pin_restarts_the_wait() {
        let s = signals(44_100);
        run_periods(&s, 2);
        let watch = Cell::new(s.rate_watch(s.periods.load(Acquire)));
        run_periods(&s, 3);
        assert!(
            s.rate_settled(&watch),
            "three periods after linking are ready"
        );
        // The provisional rate is replaced after readiness counted its periods, before the pin.
        notify_rate(&s, 48_000);
        assert_eq!(
            s.pin_rate(&watch),
            None,
            "the pin took the new rate with no period run at it"
        );
        assert!(!s.rate_settled(&watch));
        run_periods(&s, 2);
        assert!(!s.rate_settled(&watch));
        run_periods(&s, 1);
        assert!(s.rate_settled(&watch));
        assert_eq!(s.pin_rate(&watch), Some(48_000));
        assert_eq!(s.failure(), None);
        // Once pinned, any change is a fault for the running device.
        notify_rate(&s, 44_100);
        assert!(s.failure().is_some());
    }

    #[test]
    fn a_change_before_readiness_counts_from_the_change() {
        let s = signals(44_100);
        let watch = Cell::new(s.rate_watch(0));
        run_periods(&s, 2);
        notify_rate(&s, 48_000);
        run_periods(&s, 2);
        assert!(!s.rate_settled(&watch));
        run_periods(&s, 1);
        assert!(s.rate_settled(&watch));
        assert_eq!(s.pin_rate(&watch), Some(48_000));
    }
}

/// The block clock's read against a callback that stopped mid-stamp.
#[cfg(test)]
mod stamp_test {
    use super::*;

    /// A callback descheduled mid-stamp (the count left odd) holds a reader with a deadline until that
    /// deadline only (the rig's close, `EngineHost::block_clock`, reads it under `run`). Red with the
    /// deadline ignored: the read never returns.
    #[test]
    fn a_read_with_a_deadline_gives_up_on_a_stamp_left_mid_write() {
        let stamp = Arc::new(BlockStamp::default());
        stamp.seq.store(1, SeqCst);
        let (done, answer) = std::sync::mpsc::channel();
        let reader = stamp.clone();
        std::thread::spawn(move || {
            let _ = done.send(reader.read(Some(Instant::now() + Duration::from_millis(20))));
        });
        assert_eq!(
            answer.recv_timeout(Duration::from_secs(10)),
            Ok(None),
            "the read gave up at its deadline"
        );
        stamp.frame.store(4096, SeqCst);
        stamp.us.store(7, SeqCst);
        stamp.seq.store(2, SeqCst);
        assert_eq!(
            stamp.read(Some(Instant::now())),
            Some((4096, 7)),
            "a whole stamp is read even past the deadline"
        );
    }
}
