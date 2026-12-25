//! A VST3 component implemented in Rust through the real `IComponent` + `IAudioProcessor` vtables
//! (the `vst3` crate's `ComWrapper`), with counting lifecycle methods, and the host `MemStream`
//! tests. The engine-mode tests create the component through an in-process factory and load it with
//! `engine_slot` into a test device's engine, where the production `activate_component` activates it
//! and a plugin-requested restart cycles it on the owner. No DLL, audio device or GUI required.
use super::*;
#[allow(unused_imports)]
use crate::host::clap::ProcessMono;
use rtrb::RingBuffer;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};
use std::thread::ThreadId;
use std::time::{Duration, Instant};
use vst3::Steinberg::Vst::{IoMode, MediaType, RoutingInfo, SpeakerArrangement};
use vst3::Steinberg::{kNotImplemented, IBStream, TBool};

/// The thread every engine-mode test renders on (`engine_io::test_rig`).
const TEST_DEVICE_THREAD: &str = "lf-test-device";

/// Every lifecycle call the plugin sees, with the thread it saw it on. Owner-side calls
/// (`setActive`, `setupProcessing`) may lock; RT-side calls (`setProcessing`, `process`) record
/// through atomics only, so the fixture allocates nothing under the production RT alloc guard.
struct FixtureComponent {
    owner: ThreadId,
    active: AtomicBool,
    processing: AtomicBool,
    activations: AtomicUsize,
    deactivations: AtomicUsize,
    setups: AtomicUsize,
    starts: AtomicUsize,
    stops: AtomicUsize,
    processes: AtomicUsize,
    /// setActive/setupProcessing off the owner thread, setProcessing/process ON the owner thread,
    /// process while inactive or not processing, setupProcessing while active, setActive(0) while
    /// still processing — any is a violation of the VST3 call sequence.
    contract_violation: AtomicBool,
    /// What the plugin reports for its output bus / latency. The test changes them between
    /// activations to stand in for a `kIoChanged` / `kLatencyChanged` the host must re-query.
    out_channels: AtomicI32,
    latency: AtomicU32,
    main_thread_calls: Mutex<Vec<ThreadId>>,
    /// A separated edit controller's class (the engine-mode factory's); `None` = no controller.
    controller_cid: Option<TUID>,
    /// The audio input bus's channel count; 0 = no input bus, an instrument. With an input the
    /// component is an effect that echoes each input channel to its output.
    inputs: AtomicI32,
    /// The last `setupProcessing`'s sample rate (f64 bits) and max block.
    setup_rate: AtomicU64,
    setup_max_frames: AtomicI32,
    /// Written to every output channel on each process call (f32 bits; 0 leaves them silent).
    output_level: AtomicU32,
    /// setProcessing/process calls on a thread other than the test device's (engine-mode tests).
    rt_calls_off_device: AtomicUsize,
    note_ons: AtomicUsize,
    note_offs: AtomicUsize,
    last_pitch: AtomicI32,
    last_note_offset: AtomicI32,
    param_points: AtomicUsize,
    last_param: AtomicU32,
    last_param_value: AtomicU64,
    /// Lifecycle order: each of these takes the next `seq` value when its call happens.
    seq: AtomicUsize,
    stop_seq: AtomicUsize,
    deactivate_seq: AtomicUsize,
    terminate_seq: AtomicUsize,
    /// `terminate` calls.
    terminates: AtomicUsize,
    /// The component's state: what `getState` writes and `setState` replaces (the tone tests).
    state: Mutex<Vec<u8>>,
    /// Runs once at the end of the next `getState`, its state written, on the thread that called it.
    #[allow(clippy::type_complexity)]
    on_get_state: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// `setProcessing(1)` answers `kResultFalse` (a plugin that refuses to start processing).
    reject_processing_start: AtomicBool,
    /// The process call of this number (from 1; 0 = none) writes its outputs, then answers
    /// `kResultFalse` (a plugin whose call failed partway).
    fail_process_call: AtomicUsize,
    /// `setState` refuses whatever it is given.
    refuse_state: AtomicBool,
    /// `setState` applies what it is given, then refuses: a plugin that takes the fields it knows
    /// before it meets one it does not.
    half_apply_state: AtomicBool,
    set_states: AtomicUsize,
    /// A `setState` arrived while the component was active: a tone must go in before activation.
    state_set_while_active: AtomicBool,
    /// `initialize` fails (a plugin whose licence check fails); it must then never be terminated.
    refuse_init: AtomicBool,
    /// `setProcessing` answers `kNotImplemented`, the SDK `AudioEffect`'s default for a plugin that
    /// does not override it, while it processes as usual.
    processing_not_implemented: AtomicBool,
}

impl FixtureComponent {
    fn new() -> Self {
        Self {
            owner: std::thread::current().id(),
            active: AtomicBool::new(false),
            processing: AtomicBool::new(false),
            activations: AtomicUsize::new(0),
            deactivations: AtomicUsize::new(0),
            setups: AtomicUsize::new(0),
            starts: AtomicUsize::new(0),
            stops: AtomicUsize::new(0),
            processes: AtomicUsize::new(0),
            contract_violation: AtomicBool::new(false),
            out_channels: AtomicI32::new(2),
            latency: AtomicU32::new(0),
            main_thread_calls: Mutex::new(Vec::new()),
            controller_cid: None,
            inputs: AtomicI32::new(0),
            setup_rate: AtomicU64::new(0),
            setup_max_frames: AtomicI32::new(0),
            output_level: AtomicU32::new(0),
            rt_calls_off_device: AtomicUsize::new(0),
            note_ons: AtomicUsize::new(0),
            note_offs: AtomicUsize::new(0),
            last_pitch: AtomicI32::new(-1),
            last_note_offset: AtomicI32::new(-1),
            param_points: AtomicUsize::new(0),
            last_param: AtomicU32::new(0),
            last_param_value: AtomicU64::new(0),
            seq: AtomicUsize::new(0),
            stop_seq: AtomicUsize::new(0),
            deactivate_seq: AtomicUsize::new(0),
            terminate_seq: AtomicUsize::new(0),
            terminates: AtomicUsize::new(0),
            state: Mutex::new(Vec::new()),
            on_get_state: Mutex::new(None),
            reject_processing_start: AtomicBool::new(false),
            fail_process_call: AtomicUsize::new(0),
            refuse_state: AtomicBool::new(false),
            half_apply_state: AtomicBool::new(false),
            set_states: AtomicUsize::new(0),
            state_set_while_active: AtomicBool::new(false),
            refuse_init: AtomicBool::new(false),
            processing_not_implemented: AtomicBool::new(false),
        }
    }
    fn tick(&self, at: &AtomicUsize) {
        at.store(self.seq.fetch_add(1, Relaxed) + 1, Relaxed);
    }
    fn off_device(&self) {
        if std::thread::current().name() != Some(TEST_DEVICE_THREAD) {
            self.rt_calls_off_device.fetch_add(1, Relaxed);
        }
    }
    fn on_owner(&self) -> bool {
        self.owner == std::thread::current().id()
    }
    fn violate_if(&self, cond: bool) {
        if cond {
            self.contract_violation.store(true, Relaxed);
        }
    }
}

impl Class for FixtureComponent {
    type Interfaces = (IComponent, IAudioProcessor);
}

impl IPluginBaseTrait for FixtureComponent {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        if self.refuse_init.load(Relaxed) { kResultFalse } else { kResultOk }
    }
    unsafe fn terminate(&self) -> tresult {
        self.tick(&self.terminate_seq);
        self.terminates.fetch_add(1, Relaxed);
        kResultOk
    }
}

impl IComponentTrait for FixtureComponent {
    unsafe fn getControllerClassId(&self, class_id: *mut TUID) -> tresult {
        match self.controller_cid {
            Some(cid) => {
                *class_id = cid;
                kResultOk
            }
            None => kResultFalse,
        }
    }
    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }
    unsafe fn getBusCount(&self, r#type: MediaType, dir: int32) -> int32 {
        let audio = r#type == MediaTypes_::kAudio as i32;
        let event = r#type == MediaTypes_::kEvent as i32;
        let input = dir == BusDirections_::kInput as i32;
        match (audio, event, input) {
            (true, _, false) => 1, // one audio output bus
            (true, _, true) => (self.inputs.load(Relaxed) > 0) as int32, // an effect's input bus
            (_, true, true) => 1,  // one event input bus
            _ => 0,
        }
    }
    unsafe fn getBusInfo(
        &self,
        r#type: MediaType,
        dir: int32,
        index: int32,
        bus: *mut BusInfo,
    ) -> tresult {
        let input = dir == BusDirections_::kInput as i32;
        if r#type != MediaTypes_::kAudio as i32 || index != 0 || (input && self.inputs.load(Relaxed) == 0) {
            return kInvalidArgument;
        }
        // SAFETY: the host passes a valid, zeroed BusInfo.
        let bi = &mut *bus;
        bi.mediaType = r#type;
        bi.direction = dir;
        bi.channelCount = if input { self.inputs.load(Relaxed) } else { self.out_channels.load(Relaxed) };
        kResultOk
    }
    unsafe fn getRoutingInfo(&self, _in: *mut RoutingInfo, _out: *mut RoutingInfo) -> tresult {
        kResultFalse
    }
    unsafe fn activateBus(&self, _t: MediaType, _d: int32, _i: int32, _s: TBool) -> tresult {
        self.violate_if(!self.on_owner());
        kResultOk
    }
    unsafe fn setActive(&self, state: TBool) -> tresult {
        self.violate_if(!self.on_owner());
        self.main_thread_calls.lock().unwrap().push(std::thread::current().id());
        if state != 0 {
            self.violate_if(self.active.swap(true, Relaxed));
            self.activations.fetch_add(1, Relaxed);
        } else {
            self.violate_if(!self.active.swap(false, Relaxed) || self.processing.load(Relaxed));
            self.tick(&self.deactivate_seq);
            self.deactivations.fetch_add(1, Relaxed);
        }
        kResultOk
    }
    /// Reads a length prefix, then that many bytes, as a plugin that framed its own state would.
    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        self.violate_if(!self.on_owner());
        self.state_set_while_active.fetch_or(self.active.load(Relaxed), Relaxed);
        let bytes = read_stream(state);
        let framed = bytes.get(..4).map(|len| u32::from_le_bytes(len.try_into().unwrap()) as usize);
        if self.half_apply_state.load(Relaxed) && framed.is_some() {
            *self.state.lock().unwrap() = bytes[4..].to_vec();
            return kResultFalse;
        }
        if self.refuse_state.load(Relaxed) || framed != Some(bytes.len() - 4) {
            return kResultFalse;
        }
        *self.state.lock().unwrap() = bytes[4..].to_vec();
        self.set_states.fetch_add(1, Relaxed);
        kResultOk
    }
    /// Writes a placeholder, the state, then seeks back to fill the length in, as JUCE's framing
    /// does: the host's stream must seek and tell.
    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        self.violate_if(!self.on_owner());
        let stream = ComRef::<IBStream>::from_raw(state).expect("a stream");
        let body = self.state.lock().unwrap().clone();
        let mut n = 0;
        let mut at: int64 = -1;
        let written = stream.write([0u8; 4].as_ptr() as *mut c_void, 4, &mut n) == kResultOk
            && stream.write(body.as_ptr() as *mut c_void, body.len() as int32, &mut n) == kResultOk
            && stream.tell(&mut at) == kResultOk
            && stream.seek(0, IStreamSeekMode_::kIBSeekSet, std::ptr::null_mut()) == kResultOk
            && stream.write((body.len() as u32).to_le_bytes().as_ptr() as *mut c_void, 4, &mut n) == kResultOk
            && stream.seek(at, IStreamSeekMode_::kIBSeekSet, std::ptr::null_mut()) == kResultOk;
        let hook = self.on_get_state.lock().unwrap().take();
        if let Some(hook) = hook {
            hook();
        }
        if written { kResultOk } else { kResultFalse }
    }
}

/// The host stream a VST3 tone goes through (`MemStream`): a read stops at the end, a write grows
/// it (a gap a seek left reads as zeros), seek and tell agree in every mode, and a bad argument is
/// refused rather than trusted.
#[test]
fn the_host_stream_reads_writes_seeks_and_tells() {
    use IStreamSeekMode_::{kIBSeekCur, kIBSeekEnd, kIBSeekSet};
    let stream = ComWrapper::new(MemStream::reading(b"abc"));
    let ptr = stream.to_com_ptr::<IBStream>().unwrap();
    // SAFETY: every pointer handed to the stream is valid for its call.
    unsafe {
        let (mut buf, mut n, mut at) = ([0u8; 8], 0, 0);
        assert_eq!(ptr.read(buf.as_mut_ptr().cast(), 8, &mut n), kResultOk);
        assert_eq!((n, &buf[..3]), (3, &b"abc"[..]));
        assert_eq!(ptr.read(buf.as_mut_ptr().cast(), 8, &mut n), kResultOk);
        assert_eq!(n, 0, "at the end");
        assert_eq!(ptr.seek(5, kIBSeekSet, &mut at), kResultOk);
        assert_eq!(at, 5);
        assert_eq!(ptr.write(b"xy".as_ptr() as *mut c_void, 2, &mut n), kResultOk);
        assert_eq!(n, 2);
        assert_eq!(stream.bytes(), b"abc\0\0xy");
        assert_eq!(ptr.tell(&mut at), kResultOk);
        assert_eq!(at, 7);
        assert_eq!(ptr.seek(-2, kIBSeekEnd, &mut at), kResultOk);
        assert_eq!(at, 5);
        assert_eq!(ptr.seek(1, kIBSeekCur, std::ptr::null_mut()), kResultOk);
        assert_eq!(ptr.read(buf.as_mut_ptr().cast(), 1, std::ptr::null_mut()), kResultOk);
        assert_eq!(buf[0], b'y');
        assert_eq!(ptr.seek(-1, kIBSeekSet, &mut at), kInvalidArgument, "before the start");
        assert_eq!(ptr.seek(0, 7, &mut at), kInvalidArgument, "no such mode");
        assert_eq!(ptr.read(buf.as_mut_ptr().cast(), -1, &mut n), kInvalidArgument);
        assert_eq!(ptr.write(std::ptr::null_mut(), 4, &mut n), kInvalidArgument);
        assert_eq!(ptr.tell(std::ptr::null_mut()), kInvalidArgument);
        let limit = super::super::super::tone::MAX_STATE_BYTES as int64;
        assert_eq!(ptr.seek(limit, kIBSeekSet, &mut at), kResultOk);
        assert_eq!(ptr.write(b"z".as_ptr() as *mut c_void, 1, &mut n), kResultFalse, "never past the tone limit");
    }
}

/// A read past the end reads nothing and leaves the cursor where it was: a plugin that seeks past
/// the end, reads, then tells or writes lands where it seeked, not back at the end.
#[test]
fn a_read_past_the_end_keeps_the_cursor() {
    use IStreamSeekMode_::kIBSeekSet;
    let stream = ComWrapper::new(MemStream::reading(b"abc"));
    let ptr = stream.to_com_ptr::<IBStream>().unwrap();
    // SAFETY: every pointer handed to the stream is valid for its call.
    unsafe {
        let (mut buf, mut n, mut at) = ([0u8; 4], -1, 0);
        assert_eq!(ptr.seek(5, kIBSeekSet, &mut at), kResultOk);
        assert_eq!(ptr.read(buf.as_mut_ptr().cast(), 4, &mut n), kResultOk);
        assert_eq!(n, 0, "nothing past the end");
        assert_eq!(ptr.tell(&mut at), kResultOk);
        assert_eq!(at, 5, "the cursor stays where the seek put it");
        assert_eq!(ptr.write(b"xy".as_ptr() as *mut c_void, 2, &mut n), kResultOk);
        assert_eq!(stream.bytes(), b"abc\0\0xy", "the write lands at the seeked position");
    }
}

/// Zero bytes with a null buffer is a valid call (a plugin writing or reading an empty field): it
/// moves nothing, grows nothing and never touches the null pointer.
#[test]
fn a_zero_length_transfer_with_a_null_buffer_is_a_no_op() {
    use IStreamSeekMode_::kIBSeekSet;
    let stream = ComWrapper::new(MemStream::reading(b"abc"));
    let ptr = stream.to_com_ptr::<IBStream>().unwrap();
    // SAFETY: the only null buffers passed come with a zero length; the counts are optional.
    unsafe {
        let (mut n, mut at) = (-1, -1);
        assert_eq!(ptr.read(std::ptr::null_mut(), 0, &mut n), kResultOk);
        assert_eq!(n, 0);
        assert_eq!(ptr.write(std::ptr::null_mut(), 0, &mut n), kResultOk);
        assert_eq!(n, 0);
        assert_eq!(ptr.read(std::ptr::null_mut(), 0, std::ptr::null_mut()), kResultOk);
        assert_eq!(ptr.tell(&mut at), kResultOk);
        assert_eq!(at, 0, "nothing moved");
        assert_eq!(ptr.seek(5, kIBSeekSet, &mut at), kResultOk);
        assert_eq!(ptr.write(std::ptr::null_mut(), 0, std::ptr::null_mut()), kResultOk);
        assert_eq!(stream.bytes(), b"abc", "an empty write past the end grows nothing");
    }
}

/// Everything left in a host stream, read in small pieces as a plugin reading field by field would.
pub(super) unsafe fn read_stream(stream: *mut IBStream) -> Vec<u8> {
    let stream = ComRef::<IBStream>::from_raw(stream).expect("a stream");
    let (mut out, mut chunk) = (Vec::new(), [0u8; 7]);
    loop {
        let mut n = 0;
        if stream.read(chunk.as_mut_ptr().cast(), chunk.len() as int32, &mut n) != kResultOk || n <= 0 {
            return out;
        }
        out.extend_from_slice(&chunk[..n as usize]);
    }
}

/// Write `bytes` into a host stream in one call.
pub(super) unsafe fn write_stream(stream: *mut IBStream, bytes: &[u8]) -> tresult {
    let stream = ComRef::<IBStream>::from_raw(stream).expect("a stream");
    let mut n = 0;
    stream.write(bytes.as_ptr() as *mut c_void, bytes.len() as int32, &mut n)
}

impl IAudioProcessorTrait for FixtureComponent {
    unsafe fn setBusArrangements(
        &self,
        _inputs: *mut SpeakerArrangement,
        _num_ins: int32,
        _outputs: *mut SpeakerArrangement,
        _num_outs: int32,
    ) -> tresult {
        self.violate_if(!self.on_owner() || self.active.load(Relaxed));
        kResultOk
    }
    unsafe fn getBusArrangement(
        &self,
        _dir: int32,
        _index: int32,
        arr: *mut SpeakerArrangement,
    ) -> tresult {
        *arr = vst3::Steinberg::Vst::SpeakerArr::kStereo;
        kResultOk
    }
    unsafe fn canProcessSampleSize(&self, symbolic_sample_size: int32) -> tresult {
        if symbolic_sample_size == SymbolicSampleSizes_::kSample32 as i32 {
            kResultOk
        } else {
            kResultFalse
        }
    }
    unsafe fn getLatencySamples(&self) -> uint32 {
        self.latency.load(Relaxed)
    }
    unsafe fn setupProcessing(&self, setup: *mut ProcessSetup) -> tresult {
        self.violate_if(!self.on_owner() || self.active.load(Relaxed));
        self.setup_rate.store((*setup).sampleRate.to_bits(), Relaxed);
        self.setup_max_frames.store((*setup).maxSamplesPerBlock, Relaxed);
        self.main_thread_calls.lock().unwrap().push(std::thread::current().id());
        self.setups.fetch_add(1, Relaxed);
        kResultOk
    }
    unsafe fn setProcessing(&self, state: TBool) -> tresult {
        self.violate_if(self.on_owner() || !self.active.load(Relaxed));
        self.off_device();
        if state != 0 {
            self.starts.fetch_add(1, Relaxed);
            if self.reject_processing_start.load(Relaxed) {
                return kResultFalse;
            }
            self.violate_if(self.processing.swap(true, Relaxed));
        } else {
            self.violate_if(!self.processing.swap(false, Relaxed));
            self.tick(&self.stop_seq);
            self.stops.fetch_add(1, Relaxed);
        }
        if self.processing_not_implemented.load(Relaxed) { kNotImplemented } else { kResultOk }
    }
    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        self.violate_if(
            self.on_owner() || !self.active.load(Relaxed) || !self.processing.load(Relaxed),
        );
        self.off_device();
        // SAFETY: the host's ProcessData, its lists and its output rows are valid for this call;
        // the lists are read through their own vtables and at most `numSamples` frames are written.
        let data = &*data;
        if let Some(list) = ComRef::<IEventList>::from_raw(data.inputEvents) {
            for i in 0..list.getEventCount() {
                let mut e: Event = std::mem::zeroed();
                if list.getEvent(i, &mut e) != kResultOk {
                    continue;
                }
                if e.r#type == vst3::Steinberg::Vst::Event_::EventTypes_::kNoteOnEvent as u16 {
                    self.last_pitch.store(e.__field0.noteOn.pitch as i32, Relaxed);
                    self.last_note_offset.store(e.sampleOffset, Relaxed);
                    self.note_ons.fetch_add(1, Relaxed);
                } else if e.r#type == vst3::Steinberg::Vst::Event_::EventTypes_::kNoteOffEvent as u16 {
                    self.note_offs.fetch_add(1, Relaxed);
                }
            }
        }
        if let Some(changes) = ComRef::<IParameterChanges>::from_raw(data.inputParameterChanges) {
            for i in 0..changes.getParameterCount() {
                let Some(queue) = ComRef::<IParamValueQueue>::from_raw(changes.getParameterData(i)) else {
                    continue;
                };
                let (mut offset, mut value) = (0, 0.0);
                if queue.getPoint(0, &mut offset, &mut value) == kResultOk {
                    self.last_param.store(queue.getParameterId(), Relaxed);
                    self.last_param_value.store(value.to_bits(), Relaxed);
                    self.param_points.fetch_add(1, Relaxed);
                }
            }
        }
        let level = f32::from_bits(self.output_level.load(Relaxed));
        if data.numInputs > 0 && data.numOutputs > 0 {
            let (input, output) = (&*data.inputs, &*data.outputs);
            for c in 0..input.numChannels.min(output.numChannels) as usize {
                let from = std::slice::from_raw_parts(*input.__field0.channelBuffers32.add(c), data.numSamples as usize);
                let to = *output.__field0.channelBuffers32.add(c);
                std::slice::from_raw_parts_mut(to, data.numSamples as usize).copy_from_slice(from);
            }
        } else if level != 0.0 && data.numOutputs > 0 {
            let bus = &*data.outputs;
            for c in 0..bus.numChannels as usize {
                let row = *bus.__field0.channelBuffers32.add(c);
                std::slice::from_raw_parts_mut(row, data.numSamples as usize).fill(level);
            }
        }
        let call = self.processes.fetch_add(1, Relaxed) + 1;
        if call == self.fail_process_call.load(Relaxed) {
            return kResultFalse;
        }
        kResultOk // silent unless a test sets a level: the host zeroes the rows before every call
    }
    unsafe fn getTailSamples(&self) -> uint32 {
        0
    }
}

/// How long a test waits for what it expects before it fails. Far past a healthy run, since a wait
/// ends the moment its condition holds: a loaded CI runner starves no test (a 2 s bound did). Still a
/// bound, so a bug fails the test instead of hanging it.
const PATIENCE: Duration = Duration::from_secs(30);

/// Poll until `pred` holds or PATIENCE runs out; returns whether it held. A timeout names the
/// waiting line on stderr, which a failed test prints beside its assertion.
#[track_caller]
fn wait_for(pred: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + PATIENCE;
    while !pred() {
        if Instant::now() >= deadline {
            eprintln!("{}: still waiting after {PATIENCE:?}, giving up", std::panic::Location::caller());
            return false;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    true
}

// ── engine mode: the same component as a unit inside a test device's engine (`engine_slot`) ─────

mod engine {
    use super::super::super::engine_slot::{self, EngineSlotEvent, EngineSlotHandle, GaveUp, PluginFormat};
    #[allow(unused_imports)]
    use crate::host::clap::ProcessMono;
    use super::super::super::super::state::ToneRestore;
    use super::super::super::super::tone::{self, TempDir, ToneBinding, ToneIdentity};
    use super::super::controller_tests::FixtureController;
    use super::*;
    use crate::engine_io::test_rig::TestDevice;
    use lf_engine::{Command, NoteTarget, SlotKind, TimedCommand};
    use vst3::Steinberg::PFactoryInfo;

    const fn tuid(bytes: &[u8; 16]) -> TUID {
        let mut t = [0; 16];
        let mut i = 0;
        while i < 16 {
            t[i] = bytes[i] as _;
            i += 1;
        }
        t
    }
    pub(super) const COMPONENT_CID: TUID = tuid(b"BleepLoopEngineC");
    const CONTROLLER_CID: TUID = tuid(b"BleepLoopEngineE");

    /// What the factory made on the owner thread, for the test to watch.
    #[derive(Default)]
    pub(super) struct Made {
        component: Mutex<Option<ComWrapper<FixtureComponent>>>,
        controller: Mutex<Option<ComWrapper<FixtureController>>>,
        /// How many components the factory made (a load that discards a refusing instance makes two).
        components: AtomicUsize,
    }

    /// What the fixture component's `setState` does with a tone.
    #[derive(Clone, Copy, PartialEq)]
    enum StateAnswer {
        Takes,
        /// Refuses it untouched.
        Refuses,
        /// Applies it, then refuses (`half_apply_state`).
        HalfAppliesThenRefuses,
    }

    impl Made {
        pub(super) fn component(&self) -> ComWrapper<FixtureComponent> {
            self.component.lock().unwrap().clone().expect("the component was created")
        }
        pub(super) fn controller(&self) -> ComWrapper<FixtureController> {
            self.controller.lock().unwrap().clone().expect("the controller was created")
        }
    }

    /// An in-process `IPluginFactory` with two classes: the fixture component (separated, as a
    /// JUCE plugin is) and its edit controller, a `FixtureController` listing two params.
    pub(super) struct FixtureFactory {
        made: Arc<Made>,
        latency: u32,
        output_level: f32,
        inputs: i32,
        /// What every component it makes does with a `setState`.
        answer: StateAnswer,
        /// Every component it makes refuses `setProcessing(1)`.
        reject_start: bool,
        /// Every component, or every controller, it makes fails `initialize`.
        component_init_fails: bool,
        controller_init_fails: bool,
        /// The state every component it makes starts with (its defaults).
        component_state: &'static [u8],
    }

    impl FixtureFactory {
        /// An instrument with no latency, silent, that takes its tone and starts processing.
        pub(super) fn new(made: Arc<Made>) -> Self {
            Self {
                made,
                latency: 0,
                output_level: 0.0,
                inputs: 0,
                answer: StateAnswer::Takes,
                reject_start: false,
                component_init_fails: false,
                controller_init_fails: false,
                component_state: b"",
            }
        }
    }

    impl Class for FixtureFactory {
        type Interfaces = (IPluginFactory,);
    }

    impl IPluginFactoryTrait for FixtureFactory {
        unsafe fn getFactoryInfo(&self, _info: *mut PFactoryInfo) -> tresult {
            kResultFalse
        }
        unsafe fn countClasses(&self) -> int32 {
            2
        }
        unsafe fn getClassInfo(&self, index: int32, info: *mut PClassInfo) -> tresult {
            let (cid, name) = match index {
                0 => (COMPONENT_CID, "Engine fixture"),
                1 => (CONTROLLER_CID, "Engine fixture controller"),
                _ => return kInvalidArgument,
            };
            // SAFETY: the host passes a writable PClassInfo.
            let info = &mut *info;
            info.cid = cid;
            for (dst, byte) in info.name.iter_mut().zip(name.bytes()) {
                *dst = byte as _;
            }
            kResultOk
        }
        unsafe fn createInstance(&self, cid: FIDString, _iid: FIDString, obj: *mut *mut c_void) -> tresult {
            // SAFETY: a class id is 16 bytes; `obj` is the host's out-pointer.
            let cid = *(cid as *const TUID);
            if cid == COMPONENT_CID {
                let mut component = FixtureComponent::new();
                component.controller_cid = Some(CONTROLLER_CID);
                component.latency.store(self.latency, Relaxed);
                component.output_level.store(self.output_level.to_bits(), Relaxed);
                component.inputs.store(self.inputs, Relaxed);
                component.refuse_state.store(self.answer == StateAnswer::Refuses, Relaxed);
                component.half_apply_state.store(self.answer == StateAnswer::HalfAppliesThenRefuses, Relaxed);
                component.reject_processing_start.store(self.reject_start, Relaxed);
                component.refuse_init.store(self.component_init_fails, Relaxed);
                *component.state.lock().unwrap() = self.component_state.to_vec();
                let wrapper = ComWrapper::new(component);
                *obj = wrapper.to_com_ptr::<IComponent>().unwrap().into_raw().cast();
                *self.made.component.lock().unwrap() = Some(wrapper);
                self.made.components.fetch_add(1, Relaxed);
                kResultOk
            } else if cid == CONTROLLER_CID {
                let controller = FixtureController::new(2);
                controller.refuse_init.store(self.controller_init_fails, Relaxed);
                let wrapper = ComWrapper::new(controller);
                *obj = wrapper.to_com_ptr::<IEditController>().unwrap().into_raw().cast();
                *self.made.controller.lock().unwrap() = Some(wrapper);
                kResultOk
            } else {
                kResultFalse
            }
        }
    }

    /// A device rendering 256-frame blocks at `rate`, with a constant 0.1 as its input, paced near
    /// real time.
    fn device(rate: u32) -> TestDevice {
        TestDevice::start(rate, 256, Duration::from_millis(5), |_| 0.1)
    }

    fn rendered_near(device: &TestDevice, level: f32) -> bool {
        device.output.lock().unwrap().iter().rev().take(256).all(|&x| (x - level).abs() < 1e-3)
    }

    /// Load the fixture into `slot` through the engine-mode owner; the factory runs on the owner
    /// thread, so that thread is the component's main thread. The sink keeps every event.
    fn load(
        device: &TestDevice,
        slot: usize,
        latency: u32,
        output_level: f32,
    ) -> (EngineSlotHandle, Arc<Made>, Arc<Mutex<Vec<EngineSlotEvent>>>) {
        load_with_inputs(device, slot, latency, output_level, 0)
    }

    fn load_with_inputs(
        device: &TestDevice,
        slot: usize,
        latency: u32,
        output_level: f32,
        inputs: i32,
    ) -> (EngineSlotHandle, Arc<Made>, Arc<Mutex<Vec<EngineSlotEvent>>>) {
        load_with_tone(device, slot, latency, output_level, inputs, None, StateAnswer::Takes)
    }

    fn load_with_tone(
        device: &TestDevice,
        slot: usize,
        latency: u32,
        output_level: f32,
        inputs: i32,
        tone: Option<ToneBinding>,
        answer: StateAnswer,
    ) -> (EngineSlotHandle, Arc<Made>, Arc<Mutex<Vec<EngineSlotEvent>>>) {
        load_factory(device, slot, tone, move |made| FixtureFactory {
            latency,
            output_level,
            inputs,
            answer,
            ..FixtureFactory::new(made)
        })
    }

    /// Load through the engine-mode owner with the factory `make` builds (on the owner thread).
    fn load_factory(
        device: &TestDevice,
        slot: usize,
        tone: Option<ToneBinding>,
        make: impl FnOnce(Arc<Made>) -> FixtureFactory + Send + 'static,
    ) -> (EngineSlotHandle, Arc<Made>, Arc<Mutex<Vec<EngineSlotEvent>>>) {
        let (handle, made, seen) = try_load_factory(device, slot, tone, make);
        (handle.expect("the fixture loads into the engine"), made, seen)
    }

    /// `load_factory`, with the load's own result.
    fn try_load_factory(
        device: &TestDevice,
        slot: usize,
        tone: Option<ToneBinding>,
        make: impl FnOnce(Arc<Made>) -> FixtureFactory + Send + 'static,
    ) -> (Result<EngineSlotHandle, String>, Arc<Made>, Arc<Mutex<Vec<EngineSlotEvent>>>) {
        let made = Arc::new(Made::default());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink_seen = seen.clone();
        let handle = engine_slot::spawn(
            PluginFormat::Vst3,
            device.host().slot(slot),
            0,
            Arc::new(move |e| sink_seen.lock().unwrap().push(e)),
            tone,
            owner(made.clone(), make),
        );
        (handle, made, seen)
    }

    /// The production owner over the factory `make` builds on the owner thread.
    fn owner(
        made: Arc<Made>,
        make: impl FnOnce(Arc<Made>) -> FixtureFactory + Send + 'static,
    ) -> impl FnOnce(engine_slot::OwnerCtx) -> Result<(), String> + Send + 'static {
        move |ctx| {
            let id = super::super::super::super::scan::tuid_to_hex(&COMPONENT_CID);
            super::super::engine::run_with(ctx, &id, move || {
                let factory = ComWrapper::new(make(made));
                Ok((None, factory.to_com_ptr::<IPluginFactory>().ok_or("factory COM failed")?))
            })
        }
    }

    fn installed(device: &TestDevice, slot: usize) -> Option<(SlotKind, lf_engine::grid::Frame)> {
        device.host().core.rt.lock().unwrap().engine.as_ref().unwrap().slot(slot)
    }

    fn send(device: &TestDevice, command: Command) {
        device.host().send(TimedCommand { frame: None, command }).unwrap();
    }

    /// The component handler the owner gave the controller: how the plugin reports to the host.
    fn plugin_side_handler(made: &Made) -> ComPtr<IComponentHandler> {
        made.controller().handler.lock().unwrap().clone().expect("the owner set a component handler")
    }

    #[test]
    fn a_loaded_slot_renders_in_the_engine_and_unloads_in_order() {
        let _one = engine_slot::one_engine_test_at_a_time();
        let device = device(48_000);
        let (handle, made, _) = load(&device, 1, 32, 0.25);
        let s = made.component();
        assert_eq!(handle.kind(), SlotKind::Instrument, "no audio input: an instrument");
        assert_eq!(handle.name(), "Engine fixture");
        assert!(wait_for(|| s.processes.load(Relaxed) > 8), "the engine processes the unit");
        assert!(
            wait_for(|| device.output.lock().unwrap().iter().rev().take(256).all(|&x| x > 0.2)),
            "its output reaches the device"
        );
        assert_eq!(installed(&device, 1), Some((SlotKind::Instrument, 32)), "installed with the latency it reported");
        assert_eq!(f64::from_bits(s.setup_rate.load(Relaxed)), 48_000.0, "set up at the engine's rate");
        assert_eq!(s.setup_max_frames.load(Relaxed), 4096, "with the engine's largest block");

        handle.unload().expect("the unit comes back");
        assert_eq!(installed(&device, 1), None, "the slot is empty");
        assert_eq!((s.starts.load(Relaxed), s.stops.load(Relaxed)), (1, 1));
        assert_eq!(s.deactivations.load(Relaxed), 1);
        let (stop, deactivate, terminate) =
            (s.stop_seq.load(Relaxed), s.deactivate_seq.load(Relaxed), s.terminate_seq.load(Relaxed));
        assert!(
            0 < stop && stop < deactivate && deactivate < terminate,
            "setProcessing(0) {stop} → setActive(0) {deactivate} → terminate {terminate}"
        );
        assert!(!s.contract_violation.load(Relaxed));
        assert_eq!(s.rt_calls_off_device.load(Relaxed), 0, "setProcessing and process ran on the device thread");
    }

    /// A load its caller gave up on is undone by its owner: given up before the install, the unit
    /// never enters the engine; given up after it, the report finds nobody and the unit leaves the
    /// engine. Either way both halves are torn down in order, and the slot takes the next load.
    #[test]
    fn a_load_its_caller_gave_up_on_is_undone_and_frees_the_slot() {
        let _one = engine_slot::one_engine_test_at_a_time();
        let device = device(48_000);
        for gave_up in [GaveUp::Before, GaveUp::After] {
            let made = Arc::new(Made::default());
            let (ended, report) =
                engine_slot::spawn_given_up(device.host().slot(0), gave_up, owner(made.clone(), FixtureFactory::new));
            assert_eq!(ended, Ok(()), "{gave_up:?}: the owner ends");
            if gave_up == GaveUp::Before {
                assert_eq!(report, Some(Err("plugin load cancelled".to_string())));
            }
            // A unit left in the engine would be engaged by now.
            assert!(device.wait_blocks(4));
            assert_eq!(installed(&device, 0), None, "{gave_up:?}: the slot is empty");
            let s = made.component();
            assert_eq!((s.activations.load(Relaxed), s.deactivations.load(Relaxed)), (1, 1), "{gave_up:?}");
            assert_eq!(s.starts.load(Relaxed), s.stops.load(Relaxed), "{gave_up:?}: stopped if it started");
            let (deactivate, terminate) = (s.deactivate_seq.load(Relaxed), s.terminate_seq.load(Relaxed));
            assert!(0 < deactivate && deactivate < terminate, "{gave_up:?}: setActive(0) {deactivate} → terminate {terminate}");
            assert_eq!(made.controller().terminates.load(Relaxed), 1, "{gave_up:?}: the controller is terminated");
            assert!(!s.contract_violation.load(Relaxed), "{gave_up:?}");
        }
        let (handle, _, _) = load(&device, 0, 0, 0.0);
        handle.unload().expect("the next load takes the slot");
    }

    #[test]
    fn an_effect_slot_takes_the_live_input_and_its_wet_output_reaches_the_device() {
        let _one = engine_slot::one_engine_test_at_a_time();
        let device = device(48_000);
        let (handle, made, _) = load_with_inputs(&device, 1, 0, 0.0, 2);
        let s = made.component();
        assert_eq!(handle.kind(), SlotKind::Effect, "an audio input bus: an effect");
        assert!(wait_for(|| s.processes.load(Relaxed) > 8 && rendered_near(&device, 0.0)), "not live: silence");
        assert_eq!(installed(&device, 1), Some((SlotKind::Effect, 0)));
        send(&device, Command::SetSlotLive(1, true));
        assert!(
            wait_for(|| rendered_near(&device, 0.1)),
            "live: the device input, copied to both input channels and echoed, summed back to mono"
        );
        handle.unload().unwrap();
    }

    #[test]
    fn a_plugin_requested_restart_cycles_activation_on_the_owner_while_the_engine_renders() {
        let _one = engine_slot::one_engine_test_at_a_time();
        let device = device(48_000);
        let (handle, made, _) = load(&device, 0, 0, 0.0);
        let s = made.component();
        assert!(wait_for(|| s.processes.load(Relaxed) > 8));
        s.latency.store(64, Relaxed);
        let blocks_before = device.blocks.load(Relaxed);
        let processed_before = s.processes.load(Relaxed);

        // The plugin reports through its component handler, from a thread of its own.
        let reporter = plugin_side_handler(&made);
        std::thread::spawn(move || {
            // SAFETY: the handler is alive (held by the controller and this clone).
            assert_eq!(unsafe { reporter.restartComponent(RestartFlags_::kLatencyChanged) }, kResultOk);
        })
        .join()
        .unwrap();
        assert!(
            wait_for(|| s.activations.load(Relaxed) == 2
                && s.starts.load(Relaxed) == 2
                && s.processes.load(Relaxed) > processed_before + 8),
            "setActive(0) → setupProcessing → setActive(1) → reinstalled → processing again"
        );
        assert_eq!((s.stops.load(Relaxed), s.deactivations.load(Relaxed), s.setups.load(Relaxed)), (1, 1, 2));
        assert!(device.blocks.load(Relaxed) > blocks_before, "the device kept rendering through the restart");
        assert_eq!(
            device.host().core.counters.lock_misses.load(Relaxed),
            0,
            "the owner never held the engine while the device ran"
        );
        assert!(!s.contract_violation.load(Relaxed), "lifecycle on the owner, setProcessing/process off it");
        assert_eq!(s.rt_calls_off_device.load(Relaxed), 0, "setProcessing and process ran on the device thread");
        let owner = s.main_thread_calls.lock().unwrap().clone();
        assert_eq!(owner.len(), 5, "load: setup + activate; restart: deactivate + setup + activate");
        assert!(owner.iter().all(|t| *t == owner[0]) && owner[0] != std::thread::current().id());
        assert_eq!(installed(&device, 0), Some((SlotKind::Instrument, 64)), "reinstalled at the latency it reports now");
        handle.unload().unwrap();
    }

    /// A restart into a layout the host refuses (0 output channels, `activate_component`'s channel
    /// check): the cycle fails after `setActive(0)`, the slot stays bypassed and silent with the
    /// component inactive, and the unload still tears it down in order.
    #[test]
    fn a_restart_into_a_refused_layout_leaves_the_slot_bypassed_and_unloadable() {
        let _one = engine_slot::one_engine_test_at_a_time();
        let device = device(48_000);
        let (handle, made, _) = load(&device, 0, 0, 0.25);
        let s = made.component();
        assert!(wait_for(|| s.processes.load(Relaxed) > 8 && !rendered_near(&device, 0.0)), "it plays");

        s.out_channels.store(0, Relaxed);
        let reporter = plugin_side_handler(&made);
        std::thread::spawn(move || {
            // SAFETY: the handler is alive (held by the controller and this clone).
            assert_eq!(unsafe { reporter.restartComponent(RestartFlags_::kIoChanged) }, kResultOk);
        })
        .join()
        .unwrap();
        assert!(
            wait_for(|| s.deactivations.load(Relaxed) == 1 && rendered_near(&device, 0.0)),
            "the cycle ran setActive(0) and the slot went silent"
        );
        // The cycle runs on the owner in one turn; past it, a reactivation would have shown by now.
        std::thread::sleep(Duration::from_millis(200));
        assert!(rendered_near(&device, 0.0), "still silent");
        assert_eq!(installed(&device, 0), None, "the refused unit stays out of the engine");
        assert_eq!(s.activations.load(Relaxed), 1, "setActive(1) never ran on the refused layout");
        assert_eq!(s.setups.load(Relaxed), 1, "refused at the bus read-back, before setupProcessing");
        assert!(!s.active.load(Relaxed), "the component is left inactive");
        assert!(!s.contract_violation.load(Relaxed), "the failed cycle kept the call sequence");

        handle.unload().expect("a bypassed slot still unloads");
        assert_eq!(s.deactivations.load(Relaxed), 1, "the unload sends no setActive(0) to an inactive component");
        assert!(s.terminate_seq.load(Relaxed) > 0, "terminated");
        assert!(!s.contract_violation.load(Relaxed), "and the unload kept the call sequence");
    }

    /// A plugin that refuses `setProcessing(1)` in the engine: asked once, never processed, silent,
    /// and never sent a `setProcessing(0)` it did not start; it still unloads in order.
    #[test]
    fn a_refused_processing_start_leaves_the_installed_slot_silent_and_unloadable() {
        let _one = engine_slot::one_engine_test_at_a_time();
        let device = device(48_000);
        let (handle, made, _) = load_refusing_start(&device, 0);
        let s = made.component();
        assert!(wait_for(|| s.starts.load(Relaxed) == 1), "the engine asks it to start");
        let blocks = device.blocks.load(Relaxed);
        assert!(wait_for(|| device.blocks.load(Relaxed) > blocks + 8), "the device keeps rendering");
        assert_eq!(s.starts.load(Relaxed), 1, "asked once, not every block");
        assert_eq!(s.processes.load(Relaxed), 0, "process never runs after the refusal");
        assert!(rendered_near(&device, 0.0), "the slot is silent");
        assert_eq!(installed(&device, 0), Some((SlotKind::Instrument, 0)), "it stays installed until reinstalled");

        handle.unload().expect("it unloads");
        assert_eq!(s.stops.load(Relaxed), 0, "a processor that never started is not stopped");
        assert_eq!(s.deactivations.load(Relaxed), 1);
        assert!(!s.contract_violation.load(Relaxed));
    }

    /// A full parameter queue: the set is refused and the edit controller never hears the value the
    /// processor did not get. A plugin that refuses to start keeps the unit from draining the ring.
    #[test]
    fn a_param_set_into_a_full_queue_is_refused_and_never_reaches_the_controller() {
        let _one = engine_slot::one_engine_test_at_a_time();
        let device = device(48_000);
        let (handle, made, _) = load_refusing_start(&device, 0);
        let s = made.component();
        assert!(wait_for(|| s.starts.load(Relaxed) == 1), "installed; the ring is never drained now");
        let capacity = super::super::super::EVENT_RING_CAP;
        for i in 0..capacity {
            handle.set_param(1001, i as f64 / capacity as f64).expect("the queue has room");
        }
        let err = handle.set_param(1001, 0.999).expect_err("the queue is full");
        assert!(err.contains("event queue is full"), "{err}");
        let controller = made.controller();
        assert!(
            wait_for(|| controller.set_normalized.lock().unwrap().len() == capacity),
            "the controller hears every value the queue took"
        );
        std::thread::sleep(Duration::from_millis(100)); // a few more owner turns
        let heard = controller.set_normalized.lock().unwrap().clone();
        assert_eq!(heard.len(), capacity, "and nothing more");
        assert!(heard.iter().all(|&(_, value)| value != 0.999), "the refused value never reaches it");
        handle.unload().unwrap();
    }

    /// `load` with a component that refuses `setProcessing(1)` (output 0.25, were it to play).
    fn load_refusing_start(
        device: &TestDevice,
        slot: usize,
    ) -> (EngineSlotHandle, Arc<Made>, Arc<Mutex<Vec<EngineSlotEvent>>>) {
        load_factory(device, slot, None, |made| FixtureFactory {
            output_level: 0.25,
            reject_start: true,
            ..FixtureFactory::new(made)
        })
    }

    /// IPluginBase: an object whose `initialize` failed is released, never terminated. A component
    /// that fails fails the load; a separated controller that fails leaves the plugin without one.
    /// One that initialised is terminated once at the unload.
    #[test]
    fn a_half_that_fails_to_initialise_is_never_terminated() {
        let _one = engine_slot::one_engine_test_at_a_time();
        let device = device(48_000);
        let (handle, made, _) = load(&device, 0, 0, 0.0);
        handle.unload().unwrap();
        assert_eq!(made.controller().terminates.load(Relaxed), 1, "an initialised controller is terminated");

        let (loaded, made, _) =
            try_load_factory(&device, 0, None, |made| FixtureFactory { component_init_fails: true, ..FixtureFactory::new(made) });
        let err = loaded.err().expect("a component that fails initialize fails the load");
        assert!(err.contains("initialize"), "{err}");
        assert_eq!(made.component().terminate_seq.load(Relaxed), 0, "the failed component was never terminated");
        assert_eq!(installed(&device, 0), None);

        let (handle, made, _) =
            load_factory(&device, 0, None, |made| FixtureFactory { controller_init_fails: true, ..FixtureFactory::new(made) });
        let s = made.component();
        assert!(wait_for(|| s.processes.load(Relaxed) > 4), "the component plays without a controller");
        handle.unload().unwrap();
        assert_eq!(made.controller().terminates.load(Relaxed), 0, "the failed controller was never terminated");
        assert!(s.terminate_seq.load(Relaxed) > 0, "the component still terminates");
        assert!(!s.contract_violation.load(Relaxed));
    }

    /// A fresh separated controller learns the processor's state before the load is reported (the SDK
    /// host's `setComponentState` after it connects the halves): with no tone, the editor and the
    /// listed values start from what the processor plays, not from the controller's own defaults.
    #[test]
    fn a_fresh_controller_hears_the_component_state_without_a_tone() {
        let _one = engine_slot::one_engine_test_at_a_time();
        let device = device(48_000);
        let (handle, made, _) =
            load_factory(&device, 0, None, |made| FixtureFactory { component_state: b"defaults", ..FixtureFactory::new(made) });
        assert_eq!(handle.tone(), None, "no tone");
        assert_eq!(
            *made.controller().state_calls.lock().unwrap(),
            [("setComponentState", framed(b"defaults"))],
            "the controller heard the component's state once, before the load was reported"
        );
        handle.unload().unwrap();
        assert!(!made.component().contract_violation.load(Relaxed));
    }

    #[test]
    fn a_note_sent_through_the_engine_reaches_the_plugin() {
        let _one = engine_slot::one_engine_test_at_a_time();
        let device = device(48_000);
        let (handle, made, _) = load(&device, 0, 0, 0.0);
        let s = made.component();
        assert!(wait_for(|| s.processes.load(Relaxed) > 4));
        send(&device, Command::SelectInstrument(NoteTarget::Slot(0)));
        send(&device, Command::NoteOn(62, 0.5));
        assert!(wait_for(|| s.note_ons.load(Relaxed) == 1), "the note-on reaches the plugin");
        assert_eq!(s.last_pitch.load(Relaxed), 62);
        send(&device, Command::NoteOff(62));
        assert!(wait_for(|| s.note_offs.load(Relaxed) == 1), "and its note-off");
        handle.unload().unwrap();
    }

    #[test]
    fn host_and_editor_param_changes_reach_both_halves_and_a_relist_reaches_the_caller() {
        let _one = engine_slot::one_engine_test_at_a_time();
        let device = device(48_000);
        let (handle, made, seen) = load(&device, 0, 0, 0.0);
        let s = made.component();
        assert!(handle.set_param(7, 0.1).is_err(), "an id the controller never listed");
        handle.set_param(1001, 0.3).unwrap();
        assert!(wait_for(|| s.param_points.load(Relaxed) == 1), "the processor gets the value");
        assert_eq!((s.last_param.load(Relaxed), f64::from_bits(s.last_param_value.load(Relaxed))), (1001, 0.3));
        let controller = made.controller();
        assert!(
            wait_for(|| controller.set_normalized.lock().unwrap().as_slice() == [(1001, 0.3)]),
            "and so does the edit controller"
        );

        // A knob moved in the plugin's editor: the processor hears it and the caller is told.
        // SAFETY: the handler is alive (held by the controller and this clone).
        assert_eq!(unsafe { plugin_side_handler(&made).performEdit(1000, 0.6) }, kResultOk);
        assert!(wait_for(|| s.param_points.load(Relaxed) == 2 && s.last_param.load(Relaxed) == 1000));
        assert_eq!(seen.lock().unwrap().as_slice(), [EngineSlotEvent::ParamChanged { id: 1000, value: 0.6 }]);

        // A preset loaded inside the plugin: the caller is told to list the params again.
        // SAFETY: as above.
        let reported = unsafe { plugin_side_handler(&made).restartComponent(RestartFlags_::kParamValuesChanged) };
        assert_eq!(reported, kResultOk);
        assert!(wait_for(|| seen.lock().unwrap().last() == Some(&EngineSlotEvent::ParamsChanged)));
        assert_eq!(s.activations.load(Relaxed), 1, "a re-list is not a restart");
        handle.unload().unwrap();
    }

    fn identity() -> ToneIdentity {
        ToneIdentity { format: "vst3".into(), path: r"C:\fixture.vst3".into(), id: "engine-fixture".into() }
    }

    /// The fixture's tone as the store holds it: its component and controller states.
    fn stored(dir: &TempDir) -> Option<(Vec<u8>, Vec<u8>)> {
        let tone = dir.binding(0, identity()).store.load(0, &identity()).unwrap()?;
        let (component, controller) = tone::decode_vst3(&tone.state).unwrap();
        Some((component.to_vec(), controller.to_vec()))
    }

    /// A component state as the fixture frames it: a u32 length, then the bytes.
    fn framed(body: &[u8]) -> Vec<u8> {
        [&(body.len() as u32).to_le_bytes()[..], body].concat()
    }

    fn store_tone(dir: &TempDir, component: &[u8], controller: &[u8]) {
        let t = tone::Tone { identity: identity(), name: "Engine fixture".into(), state: tone::encode_vst3(component, controller) };
        dir.binding(0, identity()).store.save_encoded(0, &tone::encode(&t)).unwrap();
    }

    #[test]
    fn a_stored_tone_reaches_both_halves_before_activation_and_saves_follow_changes() {
        let _one = engine_slot::one_engine_test_at_a_time();
        let device = device(48_000);
        let dir = TempDir::new("vst3-engine");
        store_tone(&dir, &framed(b"component v"), b"controller v");
        let (handle, made, _) = load_with_tone(&device, 0, 0, 0.0, 0, Some(dir.binding(0, identity())), StateAnswer::Takes);
        let (s, controller) = (made.component(), made.controller());
        assert_eq!(handle.tone(), Some(ToneRestore::Restored));
        assert_eq!(*s.state.lock().unwrap(), b"component v", "the component read the stream it was given");
        assert!(!s.state_set_while_active.load(Relaxed), "the tone went in before setActive(1)");
        assert_eq!(
            *controller.state_calls.lock().unwrap(),
            [("setComponentState", b"\x0b\0\0\0component v".to_vec()), ("setState", b"controller v".to_vec())],
            "the controller hears the component's state from its start, then its own"
        );
        assert!(wait_for(|| s.processes.load(Relaxed) > 4), "and the plugin runs");

        // An export takes the tone fresh, through a stream that had to seek and tell.
        *s.state.lock().unwrap() = b"component w".to_vec();
        *controller.state.lock().unwrap() = b"controller w".to_vec();
        let file = tone::decode(&handle.take_tone().unwrap()).unwrap();
        assert_eq!(file.identity, identity());
        let w = framed(b"component w");
        assert_eq!(tone::decode_vst3(&file.state).unwrap(), (&w[..], &b"controller w"[..]));
        assert_eq!(stored(&dir), Some((w, b"controller w".to_vec())), "and it lands in the store");

        // A host parameter set is a change: saved once it has been quiet for SAVE_QUIET.
        *s.state.lock().unwrap() = b"component x".to_vec();
        handle.set_param(1001, 0.3).unwrap();
        assert!(
            wait_for(|| stored(&dir).is_some_and(|(c, _)| c.ends_with(b"component x"))),
            "debounced save after a host set"
        );

        // An editor's performEdit is a change too; an unload saves it at once.
        *s.state.lock().unwrap() = b"component y".to_vec();
        // SAFETY: the handler is alive (held by the controller and this clone).
        assert_eq!(unsafe { plugin_side_handler(&made).performEdit(1000, 0.6) }, kResultOk);
        handle.unload().unwrap();
        assert!(stored(&dir).is_some_and(|(c, _)| c.ends_with(b"component y")), "saved before the teardown");
        assert!(!s.contract_violation.load(Relaxed), "state calls on the owner thread");
    }

    /// A change the plugin reports after the owner loop's last turn (a `restartComponent` with
    /// `kParamValuesChanged`, a preset loaded inside it, once the unload had begun): the unload
    /// collects it and stores the tone the plugin has then, its bytes exactly, and tells no caller.
    #[test]
    fn a_change_reported_after_the_last_owner_turn_is_in_the_tone_the_unload_stores() {
        let _one = engine_slot::one_engine_test_at_a_time();
        let device = device(48_000);
        let dir = TempDir::new("vst3-late-change");
        let (handle, made, seen) = load_with_tone(&device, 0, 0, 0.0, 0, Some(dir.binding(0, identity())), StateAnswer::Takes);
        let (s, controller) = (made.component(), made.controller());
        assert!(wait_for(|| s.processes.load(Relaxed) > 4));
        *s.state.lock().unwrap() = b"component v".to_vec();

        // Hold the owner inside an export's save, past this turn's drain of the restart flags.
        let (inside, entered) = std::sync::mpsc::channel();
        let (release, go) = std::sync::mpsc::channel::<()>();
        *s.on_get_state.lock().unwrap() = Some(Box::new(move || {
            inside.send(()).unwrap();
            let _ = go.recv_timeout(PATIENCE);
        }));
        let export = handle.start_tone_save().unwrap();
        entered.recv_timeout(PATIENCE).expect("the owner is inside the save");
        *s.state.lock().unwrap() = b"component w".to_vec();
        *controller.state.lock().unwrap() = b"controller w".to_vec();
        // SAFETY: the handler is alive (held by the controller and this clone).
        let reported = unsafe { plugin_side_handler(&made).restartComponent(RestartFlags_::kParamValuesChanged) };
        assert_eq!(reported, kResultOk);
        // The unload is asked for before the owner gets on: its loop ends without another turn.
        handle.stop_serving();
        release.send(()).unwrap();
        let export = tone::decode(&export.recv_timeout(PATIENCE).unwrap().unwrap().bytes).unwrap();
        let v = framed(b"component v");
        assert_eq!(tone::decode_vst3(&export.state).unwrap().0, &v[..], "the export took the state before the change");
        handle.unload().unwrap();
        assert_eq!(stored(&dir), Some((framed(b"component w"), b"controller w".to_vec())), "the unload stored the changed tone");
        assert!(!seen.lock().unwrap().contains(&EngineSlotEvent::ParamsChanged), "and no caller is told from the teardown");
        assert!(!s.contract_violation.load(Relaxed), "state calls on the owner thread");
    }

    #[test]
    fn a_tone_the_plugin_refuses_or_a_corrupt_file_loads_at_the_defaults() {
        let _one = engine_slot::one_engine_test_at_a_time();
        let device = device(48_000);
        let dir = TempDir::new("vst3-refused");
        store_tone(&dir, &framed(b"component v"), b"");
        let kept = Some((framed(b"component v"), Vec::new()));
        let (handle, made, _) = load_with_tone(&device, 0, 0, 0.0, 0, Some(dir.binding(0, identity())), StateAnswer::Refuses);
        let s = made.component();
        assert_eq!(handle.tone(), Some(ToneRestore::Failed), "refused, reported");
        assert!(s.state.lock().unwrap().is_empty(), "the component kept its defaults");
        assert!(wait_for(|| s.processes.load(Relaxed) > 4), "and the load went on");
        // The app's exit: a save asked of every slot, then the unload. Neither writes the defaults over
        // the tone the plugin refused (a reinstalled version of it may take it again).
        let exit = handle.start_tone_save().unwrap().recv_timeout(PATIENCE).unwrap().unwrap().bytes;
        let exit = tone::decode(&exit).unwrap();
        let (component, _) = tone::decode_vst3(&exit.state).unwrap();
        assert_eq!(component, &framed(b"")[..], "the save still hands back what plays: the defaults");
        assert_eq!(stored(&dir), kept, "the exit's save leaves the stored tone alone");
        handle.unload().unwrap();
        assert_eq!(stored(&dir), kept, "so does the unload");
        // A change the player makes is what the defaults replace it for.
        let (handle, _, _) = load_with_tone(&device, 0, 0, 0.0, 0, Some(dir.binding(0, identity())), StateAnswer::Refuses);
        handle.set_param(1001, 0.3).unwrap();
        handle.unload().unwrap();
        assert_eq!(stored(&dir), Some((framed(b""), Vec::new())), "a change is saved as usual");
        store_tone(&dir, &framed(b"component v"), b"");

        let path = dir.0.join(identity().file_name(0));
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&path, &bytes[..bytes.len() - 3]).unwrap();
        let (handle, made, _) = load_with_tone(&device, 1, 0, 0.0, 0, Some(dir.binding(0, identity())), StateAnswer::Takes);
        assert_eq!(handle.tone(), Some(ToneRestore::Failed), "a truncated file is no tone");
        assert_eq!(made.component().set_states.load(Relaxed), 0, "and never reaches the plugin");
        handle.unload().unwrap();
    }

    #[test]
    fn a_tone_the_plugin_half_takes_then_refuses_leaves_a_fresh_instance_at_its_defaults() {
        let _one = engine_slot::one_engine_test_at_a_time();
        let device = device(48_000);
        let dir = TempDir::new("vst3-half");
        store_tone(&dir, &framed(b"component v"), b"controller v");
        let answer = StateAnswer::HalfAppliesThenRefuses;
        let (handle, made, _) = load_with_tone(&device, 0, 0, 0.0, 0, Some(dir.binding(0, identity())), answer);
        assert_eq!(handle.tone(), Some(ToneRestore::Failed), "refused, reported");
        assert_eq!(made.components.load(Relaxed), 2, "the instance that took part of the tone was discarded");
        let s = made.component();
        assert!(s.state.lock().unwrap().is_empty(), "the running component is at its true defaults");
        assert_eq!(
            *made.controller().state_calls.lock().unwrap(),
            [("setComponentState", framed(b""))],
            "and its controller heard only those"
        );
        assert!(wait_for(|| s.processes.load(Relaxed) > 4), "and it runs");
        handle.unload().unwrap();
        assert_eq!(stored(&dir), Some((framed(b"component v"), b"controller v".to_vec())), "the stored tone stays");
        assert!(!s.contract_violation.load(Relaxed));
    }

    #[test]
    fn a_load_from_before_an_import_never_writes_over_it() {
        let _one = engine_slot::one_engine_test_at_a_time();
        let device = device(48_000);
        let dir = TempDir::new("vst3-import");
        let (handle, made, _) = load_with_tone(&device, 0, 0, 0.0, 0, Some(dir.binding(0, identity())), StateAnswer::Takes);
        assert_eq!(handle.tone(), None, "nothing stored yet");
        let t = tone::Tone { identity: identity(), name: "Engine fixture".into(), state: tone::encode_vst3(b"imported", b"") };
        dir.store().import(0, &tone::encode(&t), &identity()).unwrap();
        *made.component().state.lock().unwrap() = b"this load".to_vec();
        handle.set_param(1001, 0.3).unwrap();
        let file = tone::decode(&handle.take_tone().unwrap()).unwrap();
        assert!(tone::decode_vst3(&file.state).unwrap().0.ends_with(b"this load"), "an export still gets this load's state");
        handle.unload().unwrap();
        assert_eq!(stored(&dir), Some((b"imported".to_vec(), Vec::new())), "the store keeps the import");
    }

    /// `reactivate` at terms unlike the load's (48 kHz, 64 frames) deactivates the component, sets it up
    /// at the new rate and block and activates it, and hands the unit back re-armed: one process call
    /// takes a whole block of the new size. Refused terms (rate 0, no device) hand the unit back with
    /// why and leave the component inactive.
    #[test]
    fn reactivate_rearms_the_unit_at_new_terms_and_a_refusal_leaves_the_plugin_inactive() {
        use super::super::engine::Vst3;
        use crate::engine_io::unit_host::Terms;
        use engine_slot::OwnedPlugin;
        use lf_engine::UnitProcessor;

        let made = Arc::new(Made::default());
        let factory = ComWrapper::new(FixtureFactory { output_level: 0.5, ..FixtureFactory::new(made.clone()) });
        let opened = (None, factory.to_com_ptr::<IPluginFactory>().unwrap());
        let id = super::super::super::super::scan::tuid_to_hex(&COMPONENT_CID);
        let (mut plugin, unit) = Vst3::bare(opened, &id, 48_000, 64).unwrap();
        let s = made.component();

        let terms = Terms { generation: 7, rate: 44_100, max_block: 512 };
        let unit = plugin.reactivate(unit, terms).unwrap_or_else(|(_, e)| panic!("reactivate failed: {e}"));
        assert_eq!((s.deactivations.load(Relaxed), s.activations.load(Relaxed)), (1, 2), "deactivated, then activated");
        assert_eq!(f64::from_bits(s.setup_rate.load(Relaxed)), 44_100.0);
        assert_eq!(s.setup_max_frames.load(Relaxed), 512);
        let unit = std::thread::spawn(move || {
            let mut unit = unit;
            let (input, mut out) = ([0.0f32; 512], [0.0f32; 512]);
            unit.process_mono(0, &input, &[], &mut out);
            assert!(out.iter().all(|&x| x == 0.5), "the whole block heard");
            unit.stop();
            unit
        })
        .join()
        .unwrap();
        assert_eq!(s.processes.load(Relaxed), 1, "a 512-frame block in one call: re-armed for the new max");

        let refused = Terms { generation: 8, rate: 0, max_block: 512 };
        let (back, why) = match plugin.reactivate(unit, refused) {
            Ok(_) => panic!("rate 0 must be refused"),
            Err(refusal) => refusal,
        };
        assert_eq!(why, "no audio device is open");
        assert!(!s.active.load(Relaxed), "the component is left inactive");
        assert_eq!((s.deactivations.load(Relaxed), s.activations.load(Relaxed)), (2, 2));
        plugin.release(Some(back));
        assert!(!s.contract_violation.load(Relaxed));
    }

    #[test]
    fn an_eviction_reactivates_the_plugin_at_the_new_rate() {
        let _one = engine_slot::one_engine_test_at_a_time();
        let device = device(48_000);
        let (handle, made, _) = load(&device, 1, 0, 0.0);
        let s = made.component();
        assert!(wait_for(|| s.processes.load(Relaxed) > 4));

        device.rebuild_at(44_100, 1024);
        assert!(
            wait_for(|| s.activations.load(Relaxed) == 2 && s.starts.load(Relaxed) == 2),
            "the owner took the unit back and reinstalled it"
        );
        assert_eq!(f64::from_bits(s.setup_rate.load(Relaxed)), 44_100.0, "set up again at the new rate");
        assert_eq!(s.setup_max_frames.load(Relaxed), 1024, "and the new engine's block");
        assert_eq!((s.stops.load(Relaxed), s.deactivations.load(Relaxed)), (1, 1));
        let processed = s.processes.load(Relaxed);
        assert!(wait_for(|| s.processes.load(Relaxed) > processed + 4), "the new engine processes it");
        assert!(installed(&device, 1).is_some());
        assert!(!s.contract_violation.load(Relaxed));
        handle.unload().unwrap();
        assert_eq!(s.deactivations.load(Relaxed), 2);
    }
}

// ── the chain unit's owner (`unit_owner::serve_unit`) over the same in-process factory ─────────────

mod unit_owner {
    use super::super::super::engine_slot::{self, PluginFormat};
    use super::super::super::unit_owner::{self, Answer, UnitCtx, UnitOwner};
    use super::super::super::super::tone::ToneIdentity;
    use super::engine::{FixtureFactory, Made, COMPONENT_CID};
    use super::*;
    use crate::engine_io::test_rig::TestDevice;
    use crate::engine_io::unit_host::{OpState, Removal, Spec};
    use crate::engine_io::EngineHost;
    use lf_engine::UnitId;

    /// Drains the engine's events every ~2 ms, so the owner's `UnitHost::poll` sees its install
    /// settle (the feed thread's part).
    struct Feed {
        stop: Arc<AtomicBool>,
        join: Option<std::thread::JoinHandle<()>>,
    }

    impl Feed {
        fn start(host: EngineHost) -> Feed {
            let stop = Arc::new(AtomicBool::new(false));
            let stopping = stop.clone();
            let join = std::thread::spawn(move || {
                let mut events = Vec::new();
                while !stopping.load(Relaxed) {
                    events.clear();
                    host.drain_feed_taps(&mut events, None, None, None);
                    std::thread::sleep(Duration::from_millis(2));
                }
            });
            Feed { stop, join: Some(join) }
        }
    }

    impl Drop for Feed {
        fn drop(&mut self) {
            self.stop.store(true, Relaxed);
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
        }
    }

    /// The production chain-unit owner over a fresh in-process factory recording into `made`.
    fn runner(made: Arc<Made>) -> impl FnOnce(UnitCtx) -> Result<(), String> + Send + 'static {
        move |ctx| {
            let id = super::super::super::super::scan::tuid_to_hex(&COMPONENT_CID);
            super::super::engine::run_unit_with(ctx, &id, move || {
                let factory = ComWrapper::new(FixtureFactory::new(made));
                Ok((None, factory.to_com_ptr::<IPluginFactory>().ok_or("factory COM failed")?))
            })
        }
    }

    fn seat(device: &TestDevice, slot: usize, id: UnitId, made: &Arc<Made>) -> UnitOwner {
        let identity = ToneIdentity { format: "vst3".into(), path: r"C:\fixture.vst3".into(), id: "fixture".into() };
        let unit_host = device.host().unit(slot, id, Spec::Plugin(identity), 0, false).expect("reserve chain unit");
        let (owner, answer) =
            unit_owner::spawn_unit(PluginFormat::Vst3, unit_host, 0, Arc::new(|_| {}), None, runner(made.clone()))
                .expect("the unit's owner answers");
        assert_eq!(answer, Answer::Seated { name: "Engine fixture".to_string(), tone: None });
        owner
    }

    fn remove(device: &TestDevice, id: UnitId, owner: UnitOwner) {
        let Removal::Sent(op) = device.host().remove_unit(id).expect("remove_unit") else {
            panic!("a seated unit's removal is sent");
        };
        assert_eq!(device.host().wait_op(op, PATIENCE).expect("wait_op"), OpState::Applied);
        assert!(wait_for(|| owner.is_finished()), "the owner ends by itself after its removal");
        owner.stop().expect("released in order");
    }

    /// (component terminates, controller terminates) of what `made` holds.
    fn terminated(made: &Made) -> (usize, usize) {
        (made.component().terminates.load(Relaxed), made.controller().terminates.load(Relaxed))
    }

    /// Two owners over the in-process factory, two ids: each removal terminates its own component and
    /// controller exactly once. (`InitDll`/`ExitDll` pair on a real module, which no fixture has.)
    #[test]
    fn two_vst3_owners_each_terminate_their_own_halves_once_on_removal() {
        let _one = engine_slot::one_engine_test_at_a_time();
        let device = TestDevice::start(48_000, 256, Duration::from_millis(5), |_| 0.1);
        let _feed = Feed::start(device.host().clone());
        let (first, second) = (Arc::new(Made::default()), Arc::new(Made::default()));
        let first_owner = seat(&device, 0, 71, &first);
        let second_owner = seat(&device, 1, 72, &second);
        assert!(
            wait_for(|| first.component().processes.load(Relaxed) > 8 && second.component().processes.load(Relaxed) > 8),
            "both process"
        );
        assert_eq!((terminated(&first), terminated(&second)), ((0, 0), (0, 0)));

        remove(&device, 71, first_owner);
        assert_eq!(terminated(&first), (1, 1), "the first removal terminates the first's halves once");
        assert_eq!(terminated(&second), (0, 0), "and leaves the other's alone");
        let processed = second.component().processes.load(Relaxed);
        assert!(wait_for(|| second.component().processes.load(Relaxed) > processed + 8), "the other still processes");

        remove(&device, 72, second_owner);
        assert_eq!(terminated(&second), (1, 1), "the second removal terminates the second's halves once");
        assert_eq!(terminated(&first), (1, 1), "the first's stay terminated once");
        for made in [&first, &second] {
            let s = made.component();
            let (stop, deactivate, terminate) =
                (s.stop_seq.load(Relaxed), s.deactivate_seq.load(Relaxed), s.terminate_seq.load(Relaxed));
            assert!(0 < stop && stop < deactivate && deactivate < terminate, "{stop} < {deactivate} < {terminate}");
            assert!(!s.contract_violation.load(Relaxed));
        }
    }
}

/// The unit on its own, with a plugin that refuses `setProcessing(1)`: the refusal latches
/// `FAULT_START` (what the owner reports), the unit stays silent without asking again or entering
/// `process`, and its stop sends no `setProcessing(0)`.
#[test]
fn a_unit_whose_plugin_refuses_to_start_latches_the_fault_and_stays_silent() {
    use super::engine::Vst3Unit;
    #[allow(unused_imports)]
    use crate::host::clap::ProcessMono;
    use lf_engine::UnitProcessor;

    let fixture = ComWrapper::new(FixtureComponent::new());
    let s: &FixtureComponent = &fixture;
    s.output_level.store(0.5f32.to_bits(), Relaxed);
    s.reject_processing_start.store(true, Relaxed);
    let component = fixture.to_com_ptr::<IComponent>().unwrap();
    let processor = component.cast::<IAudioProcessor>().unwrap();
    let activation = unsafe { activate_component(&component, &processor, 48_000.0, 64) }.unwrap();
    let (_params, ring) = RingBuffer::<ParamEvent>::new(8);
    let faults = Arc::new(AtomicU32::new(0));
    let unit = Vst3Unit::new(processor, activation, 64, ring, faults.clone()).unwrap();
    let unit = std::thread::spawn(move || {
        let mut unit = unit;
        let (input, mut out) = ([0.0f32; 64], [1.0f32; 64]);
        for frame in 0..3 {
            unit.process_mono(frame * 64, &input, &[], &mut out);
            assert!(out.iter().all(|&x| x == 0.0), "silent");
        }
        unit.stop();
        unit
    })
    .join()
    .unwrap();
    assert_eq!(faults.load(Relaxed), super::super::engine_slot::FAULT_START, "the refusal is latched");
    assert_eq!(s.starts.load(Relaxed), 1, "asked once");
    assert_eq!(s.processes.load(Relaxed), 0);
    assert_eq!(s.stops.load(Relaxed), 0, "never started, never stopped");
    drop(unit);
    unsafe {
        assert_eq!(component.setActive(0), kResultOk);
    }
    assert!(!s.contract_violation.load(Relaxed));
}

/// The unit on its own, with a plugin that keeps the SDK `AudioEffect`'s `setProcessing`
/// (`kNotImplemented`, an optional notification): it is processed and heard, nothing is latched, and
/// its stop still pairs the start.
#[test]
fn a_unit_whose_plugin_does_not_implement_set_processing_plays() {
    use super::engine::Vst3Unit;
    #[allow(unused_imports)]
    use crate::host::clap::ProcessMono;
    use lf_engine::UnitProcessor;

    let fixture = ComWrapper::new(FixtureComponent::new());
    let s: &FixtureComponent = &fixture;
    s.output_level.store(0.5f32.to_bits(), Relaxed);
    s.processing_not_implemented.store(true, Relaxed);
    let component = fixture.to_com_ptr::<IComponent>().unwrap();
    let processor = component.cast::<IAudioProcessor>().unwrap();
    let activation = unsafe { activate_component(&component, &processor, 48_000.0, 64) }.unwrap();
    let (_params, ring) = RingBuffer::<ParamEvent>::new(8);
    let faults = Arc::new(AtomicU32::new(0));
    let unit = Vst3Unit::new(processor, activation, 64, ring, faults.clone()).unwrap();
    let unit = std::thread::spawn(move || {
        let mut unit = unit;
        let (input, mut out) = ([0.0f32; 64], [0.0f32; 64]);
        for frame in 0..3 {
            unit.process_mono(frame * 64, &input, &[], &mut out);
            assert!(out.iter().all(|&x| x == 0.5), "heard");
        }
        unit.stop();
        unit
    })
    .join()
    .unwrap();
    assert_eq!(faults.load(Relaxed), 0, "nothing latched");
    assert_eq!((s.starts.load(Relaxed), s.processes.load(Relaxed), s.stops.load(Relaxed)), (1, 3, 1));
    drop(unit);
    unsafe {
        assert_eq!(component.setActive(0), kResultOk);
    }
    assert!(!s.contract_violation.load(Relaxed));
}

/// The unit on its own, with a plugin whose process call writes its outputs and then fails: the
/// failure latches `FAULT_PROCESS` and that slice's output is discarded (silent, as a CLAP unit's),
/// while the slices around it play.
#[test]
fn a_unit_discards_the_output_of_a_failed_process_call() {
    use super::engine::Vst3Unit;
    #[allow(unused_imports)]
    use crate::host::clap::ProcessMono;
    use lf_engine::UnitProcessor;

    let fixture = ComWrapper::new(FixtureComponent::new());
    let s: &FixtureComponent = &fixture;
    s.output_level.store(0.5f32.to_bits(), Relaxed);
    // The second slice of the second call: 64 frames, then 200 at 64 max (64 + 64 + 64 + 8).
    s.fail_process_call.store(3, Relaxed);
    let component = fixture.to_com_ptr::<IComponent>().unwrap();
    let processor = component.cast::<IAudioProcessor>().unwrap();
    let activation = unsafe { activate_component(&component, &processor, 48_000.0, 64) }.unwrap();
    let (_params, ring) = RingBuffer::<ParamEvent>::new(8);
    let faults = Arc::new(AtomicU32::new(0));
    let unit = Vst3Unit::new(processor, activation, 64, ring, faults.clone()).unwrap();
    let (unit, out) = std::thread::spawn(move || {
        let mut unit = unit;
        let (input, mut out) = ([0.0f32; 200], [0.0f32; 200]);
        unit.process_mono(0, &input[..64], &[], &mut out[..64]);
        assert!(out[..64].iter().all(|&x| x == 0.5), "heard before the failure");
        unit.process_mono(64, &input, &[], &mut out);
        unit.stop();
        (unit, out)
    })
    .join()
    .unwrap();
    assert!(out[..64].iter().all(|&x| x == 0.5), "the slice before the failed one plays");
    assert!(out[64..128].iter().all(|&x| x == 0.0), "the failed slice is discarded: {:?}", &out[64..128]);
    assert!(out[128..].iter().all(|&x| x == 0.5), "the slices after it play");
    assert_eq!(faults.load(Relaxed), super::super::engine_slot::FAULT_PROCESS, "the failure is latched");
    assert_eq!(s.processes.load(Relaxed), 5);
    drop(unit);
    unsafe {
        assert_eq!(component.setActive(0), kResultOk);
    }
    assert!(!s.contract_violation.load(Relaxed));
}

/// The unit on its own: a call longer than the plugin's max frames goes in slices, each note lands
/// in its slice at its offset there, ring params go into the first, the outputs are summed to mono,
/// and nothing allocates once processing has started.
#[cfg(debug_assertions)]
#[test]
fn a_unit_slices_a_long_call_places_each_event_and_allocates_nothing() {
    use super::engine::Vst3Unit;
    #[allow(unused_imports)]
    use crate::host::clap::ProcessMono;
    use lf_engine::{SlotEvent, SlotEventKind, UnitProcessor};

    let fixture = ComWrapper::new(FixtureComponent::new());
    let s: &FixtureComponent = &fixture;
    s.output_level.store(0.5f32.to_bits(), Relaxed);
    let component = fixture.to_com_ptr::<IComponent>().unwrap();
    let processor = component.cast::<IAudioProcessor>().unwrap();
    let activation = unsafe { activate_component(&component, &processor, 48_000.0, 64) }.unwrap();
    let (mut params, ring) = RingBuffer::<ParamEvent>::new(8);
    let faults = Arc::new(AtomicU32::new(0));
    let unit = Vst3Unit::new(processor, activation, 64, ring, faults.clone()).unwrap();
    let (unit, runs) = std::thread::spawn(move || {
        let mut unit = unit;
        let (input, mut out) = ([0.0f32; 200], [0.0f32; 200]);
        unit.process_mono(0, &input[..64], &[], &mut out[..64]); // starts processing: one call
        params.push(ParamEvent { id: 100, value: 0.5 }).unwrap();
        let notes = [
            SlotEvent { offset: 10, kind: SlotEventKind::NoteOn { key: 60, velocity: 1.0 } },
            SlotEvent { offset: 150, kind: SlotEventKind::NoteOn { key: 64, velocity: 1.0 } },
        ];
        // A window the shared counter was reset in runs again (`rt_allocations`); count the runs.
        let mut runs = 0;
        let allocations = super::super::engine_slot::rt_allocations(|| {
            runs += 1;
            unit.process_mono(200, &input, &notes, &mut out)
        });
        assert_eq!(allocations, 0, "process allocates nothing");
        assert!(out.iter().all(|&x| x == 0.5), "both channels at 0.5, summed to mono");
        unit.stop();
        (unit, runs)
    })
    .join()
    .unwrap();
    assert_eq!(s.processes.load(Relaxed), 1 + 4 * runs, "200 frames at 64 max: 64 + 64 + 64 + 8");
    assert_eq!(s.note_ons.load(Relaxed), 2 * runs);
    assert_eq!(
        (s.last_pitch.load(Relaxed), s.last_note_offset.load(Relaxed)),
        (64, 150 - 128),
        "the second note in the third slice"
    );
    assert_eq!(s.param_points.load(Relaxed), 1, "the ring's param once, in the first slice");
    assert_eq!(faults.load(Relaxed), 0);
    drop(unit);
    unsafe {
        assert_eq!(component.setActive(0), kResultOk);
    }
    assert!(!s.contract_violation.load(Relaxed));
}

/// The unit on its own: a stereo VST3 effect driven directly through `UnitProcessor::process` keeps
/// distinct left and right impulses on their own sides across slices, with nothing of one side on
/// the other.
#[test]
fn a_stereo_unit_keeps_left_and_right_apart() {
    use super::engine::Vst3Unit;
    use lf_engine::{grid::Meter, UnitCx, UnitProcessor};

    let fixture = ComWrapper::new(FixtureComponent::new());
    let s: &FixtureComponent = &fixture;
    s.inputs.store(2, Relaxed);
    let component = fixture.to_com_ptr::<IComponent>().unwrap();
    let processor = component.cast::<IAudioProcessor>().unwrap();
    let activation = unsafe { activate_component(&component, &processor, 48_000.0, 64) }.unwrap();
    assert_eq!((activation.in_channels, activation.out_channels), (2, 2));
    let (_params, ring) = RingBuffer::<ParamEvent>::new(8);
    let faults = Arc::new(AtomicU32::new(0));
    let unit = Vst3Unit::new(processor, activation, 64, ring, faults.clone()).unwrap();
    let unit = std::thread::spawn(move || {
        let mut unit = unit;
        let (mut in_l, mut in_r) = ([0.0f32; 160], [0.0f32; 160]);
        in_l[5] = 1.0;
        in_l[70] = -0.75;
        in_r[19] = 0.5;
        in_r[135] = 0.25;
        let (mut out_l, mut out_r) = ([1.0f32; 160], [1.0f32; 160]);
        let cx = UnitCx { frame: 0, dsp_frame: 0, bpm: 120.0, meter: Meter::FOUR_FOUR };
        unit.process(&cx, [&in_l, &in_r], &[], [&mut out_l, &mut out_r]);
        assert_eq!(out_l, in_l, "left carries only the left impulses, across every slice");
        assert_eq!(out_r, in_r, "right carries only the right impulses, across every slice");
        unit.stop();
        unit
    })
    .join()
    .unwrap();
    assert_eq!(s.processes.load(Relaxed), 3, "160 frames at 64 max: 64 + 64 + 32");
    assert_eq!(faults.load(Relaxed), 0);
    drop(unit);
    unsafe {
        assert_eq!(component.setActive(0), kResultOk);
    }
    assert!(!s.contract_violation.load(Relaxed));
}

/// The unit on its own: a mono VST3 effect (`1` in, `1` out via `getBusInfo`) receives the stereo
/// pair's mean and copies its one output channel to both sides across slices
/// (`docs/unit-contract.md` §7).
#[test]
fn a_mono_unit_folds_input_to_the_mean_and_copies_output_to_both_sides() {
    use super::engine::Vst3Unit;
    use lf_engine::{grid::Meter, UnitCx, UnitProcessor};

    let fixture = ComWrapper::new(FixtureComponent::new());
    let s: &FixtureComponent = &fixture;
    s.inputs.store(1, Relaxed);
    s.out_channels.store(1, Relaxed);
    let component = fixture.to_com_ptr::<IComponent>().unwrap();
    let processor = component.cast::<IAudioProcessor>().unwrap();
    let activation = unsafe { activate_component(&component, &processor, 48_000.0, 64) }.unwrap();
    assert_eq!((activation.in_channels, activation.out_channels), (1, 1));
    let (_params, ring) = RingBuffer::<ParamEvent>::new(8);
    let faults = Arc::new(AtomicU32::new(0));
    let unit = Vst3Unit::new(processor, activation, 64, ring, faults.clone()).unwrap();
    let unit = std::thread::spawn(move || {
        let mut unit = unit;
        let (mut in_l, mut in_r) = ([0.0f32; 160], [0.0f32; 160]);
        in_l[5] = 1.0;
        in_r[19] = 0.5;
        in_l[70] = 0.75;
        in_r[70] = -0.25;
        in_l[135] = -0.5;
        in_r[135] = 0.5;
        in_l[140] = 0.75;
        in_r[140] = 0.25;
        let mut expected = [0.0f32; 160];
        expected[5] = 0.5;
        expected[19] = 0.25;
        expected[70] = 0.25;
        expected[140] = 0.5;
        let (mut out_l, mut out_r) = ([1.0f32; 160], [1.0f32; 160]);
        let cx = UnitCx { frame: 0, dsp_frame: 0, bpm: 120.0, meter: Meter::FOUR_FOUR };
        unit.process(&cx, [&in_l, &in_r], &[], [&mut out_l, &mut out_r]);
        assert_eq!(out_l, expected, "left carries the mono output of the pair's mean");
        assert_eq!(out_r, expected, "right carries the same mono output");
        unit.stop();
        unit
    })
    .join()
    .unwrap();
    assert_eq!(s.processes.load(Relaxed), 3, "160 frames at 64 max: 64 + 64 + 32");
    assert_eq!(faults.load(Relaxed), 0);
    drop(unit);
    unsafe {
        assert_eq!(component.setActive(0), kResultOk);
    }
    assert!(!s.contract_violation.load(Relaxed));
}
