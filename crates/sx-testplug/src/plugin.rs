//! The plug-in as a host sees it: Steinberg's interfaces, on the bindings of
//! the `vst3` crate.

// A VST3 plug-in is a library called through C++ interfaces: the host passes
// raw pointers, and answers are written through them. There is no safe way to
// write one, so this file and its window may.
#![allow(unsafe_code)]

use std::collections::VecDeque;
use std::ffi::{c_char, c_void};
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use vst3::Steinberg::PClassInfo_::ClassCardinality_::kManyInstances;
use vst3::Steinberg::PFactoryInfo_::FactoryFlags_::kUnicode;
use vst3::Steinberg::Vst::BusDirections_::kInput;
use vst3::Steinberg::Vst::BusInfo_::BusFlags_::kDefaultActive;
use vst3::Steinberg::Vst::BusTypes_::kMain;
use vst3::Steinberg::Vst::MediaTypes_::kAudio;
use vst3::Steinberg::Vst::ParameterInfo_::ParameterFlags_::kCanAutomate;
use vst3::Steinberg::Vst::RestartFlags_::kLatencyChanged;
use vst3::Steinberg::Vst::SpeakerArr::kStereo;
use vst3::Steinberg::Vst::SymbolicSampleSizes_::kSample32;
use vst3::Steinberg::Vst::{
    BusInfo, IAudioProcessor, IAudioProcessorTrait, IComponent, IComponentHandler,
    IComponentHandlerTrait, IComponentTrait, IEditController, IEditControllerTrait, IoMode,
    ParamID, ParamValue, ParameterInfo, ProcessData, ProcessSetup, RoutingInfo, SpeakerArrangement,
    String128, TChar,
};
use vst3::Steinberg::{
    FIDString, FUnknown, IBStream, IBStreamTrait, IPlugView, IPluginBaseTrait, IPluginFactory,
    IPluginFactory2, IPluginFactory2Trait, IPluginFactoryTrait, PClassInfo, PClassInfo2,
    PFactoryInfo, TBool, TUID, int32, kInvalidArgument, kNotImplemented, kResultFalse, kResultOk,
    tresult,
};
use vst3::{Class, ComPtr, ComRef, ComWrapper, uid};

use crate::{
    CRASH, HANG, LEARNED, LEARNS, LONGER, RESTLESS, SAID, SAYS, SILENT, SPOIL, STATE_BYTES,
    Settings, stalled,
};

const CLASS: TUID = uid(0x736D_6978, 0x6572_2074, 0x6573_7420, 0x706C_7567);
const NAME: &str = "sx-testplug";
/// Its settings one by one, but for the delay, which only the state has.
const GAIN: ParamID = 0;
const LEARN: ParamID = 1;
const CUT: ParamID = 2;
const TITLES: [&str; 3] = ["Gain", "Learn On/Off", "Cut"];
/// Under this level there is nothing to learn from.
const SOUND: f64 = 0.001;

/// The interfaces' enumerations are signed on Windows and unsigned elsewhere,
/// and the fields and arguments they go into are neither always.
fn int(value: impl TryInto<i32>) -> i32 {
    value.try_into().unwrap_or(-1)
}

/// Notes that the plug-in says its settings, if a test wants to know it.
fn note_said() {
    if let Some(file) = std::env::var_os(SILENT) {
        while Path::new(&file).exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    if let Some(file) = std::env::var_os(SAID)
        && let Ok(mut file) = File::options().create(true).append(true).open(file)
    {
        // Without the note the test fails.
        let _ = writeln!(file, "{}", std::process::id());
    }
}

fn copy_c(text: &str, out: &mut [c_char]) {
    for (byte, slot) in text.bytes().chain([0]).zip(out.iter_mut()) {
        *slot = byte as c_char;
    }
}

fn copy_wide(text: &str, out: &mut [TChar]) {
    for (unit, slot) in text.encode_utf16().chain([0]).zip(out.iter_mut()) {
        *slot = unit;
    }
}

pub(crate) fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether the plug-in has a window.
#[cfg(windows)]
fn with_window() -> bool {
    std::env::var_os(crate::WINDOW).is_some()
}

/// The host's ear for changes.
type Host = Arc<Mutex<Option<ComPtr<IComponentHandler>>>>;

/// The gain as the plug-in's window has it.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone)]
pub(crate) struct Gain {
    settings: Arc<Mutex<Settings>>,
    host: Host,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Gain {
    pub(crate) fn get(&self) -> f64 {
        lock(&self.settings).gain
    }

    /// Changes it and tells the host.
    pub(crate) fn set(&self, gain: f64) {
        let gain = gain.clamp(0.0, 1.0);
        lock(&self.settings).gain = gain;
        let host = lock(&self.host).clone();
        if let Some(host) = host {
            // SAFETY: the host keeps what it gave us alive while we hold it.
            unsafe {
                host.beginEdit(GAIN);
                host.performEdit(GAIN, gain);
                host.endEdit(GAIN);
            }
        }
    }
}

/// One instance: processor and controller in one object.
struct Effect {
    settings: Arc<Mutex<Settings>>,
    /// What is in the delay, left and right. As long as the plug-in was told to
    /// delay when it was last switched on.
    lines: Mutex<[VecDeque<f32>; 2]>,
    host: Host,
    /// It announces another delay in every call.
    restless: AtomicBool,
    /// The switch.
    learns: AtomicBool,
    /// Frames of sound since it was switched on.
    heard: AtomicUsize,
}

impl Effect {
    fn new() -> Self {
        Self {
            settings: Arc::default(),
            lines: Mutex::new([VecDeque::new(), VecDeque::new()]),
            host: Arc::default(),
            restless: AtomicBool::new(false),
            learns: AtomicBool::new(false),
            heard: AtomicUsize::new(0),
        }
    }

    /// Takes one sample and gives the one that is due.
    fn sample(&self, line: &mut VecDeque<f32>, settings: Settings, sample: f32) -> f32 {
        let level = f64::from(sample);
        if level == CRASH {
            // Not `abort`: the system may take seconds to write down why, and
            // until then the process looks like one that hangs.
            std::process::exit(3);
        }
        if level == HANG {
            loop {
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        if level == LONGER {
            lock(&self.settings).delay *= 2;
            self.announce();
        }
        if level == RESTLESS {
            self.restless.store(true, Ordering::Relaxed);
        }
        if let Some(time) = stalled(level) {
            std::thread::sleep(time);
        }
        line.push_back(if level == SPOIL { f32::NAN } else { sample });
        let due = f64::from(line.pop_front().unwrap_or_default());
        let due = due.clamp(-settings.most, settings.most);
        (due * settings.gain * (1.0 - settings.cut)) as f32
    }

    /// Learns from a sample of one side, if it was told to.
    fn learn(&self, sample: f32) {
        let is_sound = (SOUND..=1.0).contains(&f64::from(sample.abs()));
        if is_sound
            && self.learns.load(Ordering::Relaxed)
            && self.heard.fetch_add(1, Ordering::Relaxed) + 1 == LEARNS
        {
            let mut settings = lock(&self.settings);
            (settings.cut, settings.gain) = LEARNED;
        }
    }

    /// Tells the host that the delay is another from the next start on.
    fn announce(&self) {
        let host = lock(&self.host).clone();
        if let Some(host) = host {
            // SAFETY: the host keeps what it gave us alive while we hold it.
            unsafe { host.restartComponent(int(kLatencyChanged)) };
        }
    }

    /// The settings in the host's stream.
    ///
    /// # Safety
    ///
    /// `stream` is a stream or null.
    unsafe fn read(stream: *mut IBStream) -> Option<Settings> {
        // SAFETY: a stream or null, as the caller says; null gives `None`.
        let stream = unsafe { ComRef::from_raw(stream) }?;
        let mut state = [0_u8; STATE_BYTES];
        let mut read = 0;
        // SAFETY: `state` has room for the bytes asked for.
        let result = unsafe { stream.read(state.as_mut_ptr().cast(), int(STATE_BYTES), &mut read) };
        (result == kResultOk && read == int(STATE_BYTES))
            .then(|| Settings::from_state(&state))
            .flatten()
    }
}

impl Class for Effect {
    type Interfaces = (IComponent, IAudioProcessor, IEditController);
}

impl IPluginBaseTrait for Effect {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }

    unsafe fn terminate(&self) -> tresult {
        *lock(&self.host) = None;
        kResultOk
    }
}

impl IComponentTrait for Effect {
    unsafe fn getControllerClassId(&self, _class: *mut TUID) -> tresult {
        kNotImplemented
    }

    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }

    unsafe fn getBusCount(&self, media: i32, _direction: i32) -> int32 {
        i32::from(media == int(kAudio))
    }

    unsafe fn getBusInfo(
        &self,
        media: i32,
        direction: i32,
        index: int32,
        bus: *mut BusInfo,
    ) -> tresult {
        if media != int(kAudio) || index != 0 {
            return kInvalidArgument;
        }
        // SAFETY: the host passes a bus to fill, or null.
        let Some(bus) = (unsafe { bus.as_mut() }) else {
            return kInvalidArgument;
        };
        bus.mediaType = media;
        bus.direction = direction;
        bus.channelCount = 2;
        let name = if direction == int(kInput) {
            "Input"
        } else {
            "Output"
        };
        copy_wide(name, &mut bus.name);
        bus.busType = int(kMain);
        bus.flags = int(kDefaultActive).unsigned_abs();
        kResultOk
    }

    unsafe fn getRoutingInfo(&self, _in: *mut RoutingInfo, _out: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }

    unsafe fn activateBus(&self, _media: i32, _dir: i32, _index: int32, _on: TBool) -> tresult {
        kResultOk
    }

    unsafe fn setActive(&self, on: TBool) -> tresult {
        if on != 0 {
            let delay = lock(&self.settings).delay as usize;
            for line in lock(&self.lines).iter_mut() {
                line.clear();
                line.resize(delay, 0.0);
            }
        }
        kResultOk
    }

    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        // SAFETY: the host passes a stream, or null.
        match unsafe { Self::read(state) } {
            Some(settings) => {
                *lock(&self.settings) = settings;
                kResultOk
            }
            None => kResultFalse,
        }
    }

    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        // SAFETY: the host passes a stream, or null, which gives `None`.
        let Some(stream) = (unsafe { ComRef::from_raw(state) }) else {
            return kInvalidArgument;
        };
        note_said();
        let mut state = lock(&self.settings).to_state();
        let since = || SystemTime::now().duration_since(UNIX_EPOCH);
        state.extend_from_slice(&since().unwrap_or_default().as_nanos().to_le_bytes());
        std::thread::sleep(SAYS);
        state.extend_from_slice(&since().unwrap_or_default().as_nanos().to_le_bytes());
        let mut written = 0;
        // SAFETY: `state` holds the bytes offered, and the stream only reads them.
        unsafe { stream.write(state.as_mut_ptr().cast(), int(state.len()), &mut written) }
    }
}

impl IAudioProcessorTrait for Effect {
    unsafe fn setBusArrangements(
        &self,
        inputs: *mut SpeakerArrangement,
        input_count: int32,
        outputs: *mut SpeakerArrangement,
        output_count: int32,
    ) -> tresult {
        if input_count != 1 || output_count != 1 {
            return kResultFalse;
        }
        // SAFETY: one arrangement each, as the host just said.
        if unsafe { *inputs == kStereo && *outputs == kStereo } {
            kResultOk
        } else {
            kResultFalse
        }
    }

    unsafe fn getBusArrangement(
        &self,
        _direction: i32,
        index: int32,
        arrangement: *mut SpeakerArrangement,
    ) -> tresult {
        if index != 0 {
            return kInvalidArgument;
        }
        // SAFETY: the host passes an arrangement to fill.
        unsafe { *arrangement = kStereo };
        kResultOk
    }

    unsafe fn canProcessSampleSize(&self, size: int32) -> tresult {
        if size == int(kSample32) {
            kResultOk
        } else {
            kResultFalse
        }
    }

    unsafe fn getLatencySamples(&self) -> u32 {
        let lines = lock(&self.lines);
        u32::try_from(lines[0].len()).unwrap_or(u32::MAX)
    }

    unsafe fn setupProcessing(&self, _setup: *mut ProcessSetup) -> tresult {
        kResultOk
    }

    unsafe fn setProcessing(&self, _on: TBool) -> tresult {
        kResultOk
    }

    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        // SAFETY: the host passes the block to process, or null.
        let Some(data) = (unsafe { data.as_ref() }) else {
            return kInvalidArgument;
        };
        // A call without sound only brings changes of parameters.
        let Ok(frames @ 1..) = usize::try_from(data.numSamples) else {
            return kResultOk;
        };
        if data.numInputs != 1 || data.numOutputs != 1 {
            return kInvalidArgument;
        }
        // SAFETY: one bus each way, as the host just said.
        let (input, output) = unsafe { (&*data.inputs, &*data.outputs) };
        if input.numChannels != 2 || output.numChannels != 2 {
            return kInvalidArgument;
        }
        let settings = *lock(&self.settings);
        for (channel, line) in lock(&self.lines).iter_mut().enumerate() {
            // SAFETY: two channels a bus, checked above, of `frames` samples of
            // the size `canProcessSampleSize` agreed to.
            let (from, to) = unsafe {
                (
                    *input.__field0.channelBuffers32.add(channel),
                    *output.__field0.channelBuffers32.add(channel),
                )
            };
            for frame in 0..frames {
                // SAFETY: as above. The two may be the same memory, so a sample
                // is read before the one in its place is written, and no slices
                // are made of them.
                unsafe {
                    let sample = from.add(frame).read();
                    if channel == 0 {
                        self.learn(sample);
                    }
                    to.add(frame).write(self.sample(line, settings, sample));
                };
            }
        }
        if self.restless.load(Ordering::Relaxed) {
            self.announce();
        }
        kResultOk
    }

    unsafe fn getTailSamples(&self) -> u32 {
        0
    }
}

impl IEditControllerTrait for Effect {
    unsafe fn setComponentState(&self, _state: *mut IBStream) -> tresult {
        // Processor and controller are one: it has the state already.
        kResultOk
    }

    unsafe fn setState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }

    unsafe fn getState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }

    unsafe fn getParameterCount(&self) -> int32 {
        int(TITLES.len())
    }

    unsafe fn getParameterInfo(&self, index: int32, info: *mut ParameterInfo) -> tresult {
        // SAFETY: the host passes the information to fill, or null.
        let info = unsafe { info.as_mut() };
        let id = u32::try_from(index).unwrap_or(u32::MAX);
        let title = usize::try_from(index).ok().and_then(|nth| TITLES.get(nth));
        let (Some(info), Some(title)) = (info, title) else {
            return kInvalidArgument;
        };
        let new = Settings::default();
        info.id = id;
        copy_wide(title, &mut info.title);
        copy_wide(title, &mut info.shortTitle);
        copy_wide("", &mut info.units);
        info.stepCount = i32::from(id == LEARN);
        info.defaultNormalizedValue = match id {
            GAIN => new.gain,
            CUT => new.cut,
            _ => 0.0,
        };
        info.unitId = 0;
        info.flags = int(kCanAutomate);
        kResultOk
    }

    unsafe fn getParamStringByValue(
        &self,
        id: ParamID,
        value: ParamValue,
        text: *mut String128,
    ) -> tresult {
        // SAFETY: the host passes the text to fill, or null.
        let Some(text) = (unsafe { text.as_mut() }) else {
            return kInvalidArgument;
        };
        let words = match id {
            LEARN if value < 0.5 => "Off".into(),
            LEARN => "On".into(),
            _ => format!("times {value:.3}"),
        };
        copy_wide(&words, text);
        kResultOk
    }

    unsafe fn getParamValueByString(
        &self,
        _id: ParamID,
        _text: *mut TChar,
        _value: *mut ParamValue,
    ) -> tresult {
        kNotImplemented
    }

    unsafe fn normalizedParamToPlain(&self, _id: ParamID, value: ParamValue) -> ParamValue {
        value
    }

    unsafe fn plainParamToNormalized(&self, _id: ParamID, value: ParamValue) -> ParamValue {
        value
    }

    unsafe fn getParamNormalized(&self, id: ParamID) -> ParamValue {
        match id {
            GAIN => lock(&self.settings).gain,
            CUT => lock(&self.settings).cut,
            _ => f64::from(u8::from(self.learns.load(Ordering::Relaxed))),
        }
    }

    unsafe fn setParamNormalized(&self, id: ParamID, value: ParamValue) -> tresult {
        match id {
            GAIN => lock(&self.settings).gain = value,
            CUT => lock(&self.settings).cut = value,
            LEARN => {
                self.heard.store(0, Ordering::Relaxed);
                self.learns.store(value >= 0.5, Ordering::Relaxed);
            }
            _ => return kInvalidArgument,
        }
        kResultOk
    }

    unsafe fn setComponentHandler(&self, handler: *mut IComponentHandler) -> tresult {
        // SAFETY: the host passes its handler, or null, which gives `None`.
        let handler = unsafe { ComRef::from_raw(handler) };
        *lock(&self.host) = handler.map(|handler| handler.to_com_ptr());
        kResultOk
    }

    unsafe fn createView(&self, _name: FIDString) -> *mut IPlugView {
        #[cfg(windows)]
        if with_window() {
            let gain = Gain {
                settings: Arc::clone(&self.settings),
                host: Arc::clone(&self.host),
            };
            return ComWrapper::new(crate::view::View::new(gain))
                .to_com_ptr::<IPlugView>()
                .map_or(std::ptr::null_mut(), ComPtr::into_raw);
        }
        std::ptr::null_mut()
    }
}

/// What the library offers: the one effect.
struct Factory;

impl Class for Factory {
    type Interfaces = (IPluginFactory2,);
}

impl IPluginFactoryTrait for Factory {
    unsafe fn getFactoryInfo(&self, info: *mut PFactoryInfo) -> tresult {
        // SAFETY: the host passes the information to fill, or null.
        let Some(info) = (unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        copy_c("smixer", &mut info.vendor);
        copy_c("", &mut info.url);
        copy_c("", &mut info.email);
        info.flags = int(kUnicode);
        kResultOk
    }

    unsafe fn countClasses(&self) -> int32 {
        1
    }

    unsafe fn getClassInfo(&self, index: int32, info: *mut PClassInfo) -> tresult {
        // SAFETY: the host passes the information to fill, or null.
        let (0, Some(info)) = (index, unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        info.cid = CLASS;
        info.cardinality = int(kManyInstances);
        copy_c("Audio Module Class", &mut info.category);
        copy_c(NAME, &mut info.name);
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        class: FIDString,
        interface: FIDString,
        object: *mut *mut c_void,
    ) -> tresult {
        // SAFETY: the host passes the 16 bytes of a class ID.
        if unsafe { class.cast::<TUID>().read_unaligned() } != CLASS {
            return kInvalidArgument;
        }
        let Some(effect) = ComWrapper::new(Effect::new()).to_com_ptr::<FUnknown>() else {
            return kResultFalse;
        };
        let effect = effect.as_ptr();
        // SAFETY: the object lives, `effect` holds it until the end of this
        // function, and the host passes an interface ID and a place for the
        // pointer, which holds the object from then on.
        unsafe { ((*(*effect).vtbl).queryInterface)(effect, interface.cast(), object) }
    }
}

impl IPluginFactory2Trait for Factory {
    unsafe fn getClassInfo2(&self, index: int32, info: *mut PClassInfo2) -> tresult {
        // SAFETY: the host passes the information to fill, or null.
        let (0, Some(info)) = (index, unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        info.cid = CLASS;
        info.cardinality = int(kManyInstances);
        copy_c("Audio Module Class", &mut info.category);
        copy_c(NAME, &mut info.name);
        info.classFlags = 0;
        copy_c("Fx", &mut info.subCategories);
        copy_c("smixer", &mut info.vendor);
        copy_c(env!("CARGO_PKG_VERSION"), &mut info.version);
        copy_c("VST 3.8.0", &mut info.sdkVersion);
        kResultOk
    }
}

#[cfg(windows)]
#[unsafe(no_mangle)]
extern "system" fn InitDll() -> bool {
    true
}

#[cfg(windows)]
#[unsafe(no_mangle)]
extern "system" fn ExitDll() -> bool {
    true
}

#[cfg(target_os = "linux")]
#[unsafe(no_mangle)]
extern "system" fn ModuleEntry(_library: *mut c_void) -> bool {
    true
}

#[cfg(target_os = "linux")]
#[unsafe(no_mangle)]
extern "system" fn ModuleExit() -> bool {
    true
}

#[unsafe(no_mangle)]
extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    ComWrapper::new(Factory)
        .to_com_ptr::<IPluginFactory>()
        .map_or(std::ptr::null_mut(), ComPtr::into_raw)
}
