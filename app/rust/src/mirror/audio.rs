//! The phone's sound, played on this PC ("Play phone audio on this PC" in
//! the mirror window's "..." menu).
//!
//! The phone captures what its apps play (Android's playback capture, part
//! of the same screen-sharing consent) and sends it as raw PCM on
//! `input::AUDIO_STREAM`: 48 kHz stereo, 10 ms a frame, about 1.5 Mbit/s,
//! nothing to decode. Here it goes through a short buffer that absorbs
//! network jitter into the default output device (WASAPI, shared mode;
//! Windows converts the rate if the device runs at another).
//!
//! It plays on this PC's headphones or external speakers if some are
//! connected (`pick`), and moves when they come or go. The phone is silent
//! meanwhile; its volume buttons turn this PC's volume (`Speaker::turn`).
//! Only if the phone can't move its sound off Bluetooth headphones does it
//! stay there (`set_stays`).
//!
//! The choice is remembered with the window's other settings (`super::settings`).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use nudge_core::input::{AUDIO_CHANNELS, AUDIO_RATE, Input};
use windows::Win32::Devices::FunctionDiscovery::{PKEY_Device_EnumeratorName, PKEY_Device_FriendlyName};
use windows::Win32::Foundation::CloseHandle;

use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

const BYTES_PER_FRAME: usize = AUDIO_CHANNELS as usize * 2;
const BYTES_PER_MS: usize = AUDIO_RATE as usize / 1000 * BYTES_PER_FRAME;

/// Playback starts (and restarts after running dry) once this much is
/// buffered: room for network jitter without a gap. External outputs
/// (Bluetooth, mostly) take the sound in bigger bites, less evenly.
const START_MS: usize = 30;
const START_EXTERNAL_MS: usize = 60;
/// Each time it runs dry it keeps this much more, up to `START_MOST_MS`.
const START_MORE_MS: usize = 15;
const START_MOST_MS: usize = 120;
/// This much more buffered (the network caught up after a pause): the
/// oldest is dropped, so the sound stays with the picture.
const EXTRA_MS: usize = 90;

/// No sound from the phone for this long (it sends silence too): the output
/// is closed. An open one keeps Bluetooth headphones streaming from this PC,
/// and when the phone then lets go of the same headphones they send this PC
/// "play", unpausing whatever was paused here.
const IDLE: Duration = Duration::from_millis(700);

/// The user wants the phone's sound here (saved, `super::settings`).
pub(super) fn wanted() -> bool {
    super::settings::get().audio
}

/// From the menu: tells the phone, and remembers it.
pub(super) fn set_wanted(on: bool) {
    super::settings::change(|s| s.audio = on);
    log::info!("mirror: phone audio {}", if on { "on this PC" } else { "on the phone" });
    super::control::send_input(Input::Audio(on));
}

/// The phone's sound plays on its headphones (their name), so it stays
/// there (`Input::AudioStays`); empty: it comes here.
static STAYS: Mutex<String> = Mutex::new(String::new());

/// From the session task.
pub(super) fn set_stays(name: String) {
    *STAYS.lock().unwrap_or_else(|e| e.into_inner()) = name;
}

/// The headphones the phone's sound stays on, if it does.
pub(super) fn stays() -> Option<String> {
    let name = STAYS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    (!name.is_empty()).then_some(name)
}

/// Plays PCM handed to it, on a thread of its own; stops when dropped.
pub(super) struct Speaker {
    to: Sender<Vec<u8>>,
    turns: Sender<i8>,
}

/// Where the sound should play (a device's ID), as last looked up.
type Target = Arc<Mutex<String>>;

impl Speaker {
    pub fn new() -> Self {
        let (to, from) = mpsc::channel();
        let target: Target = Arc::default();
        let (turns, turned) = mpsc::channel();
        watch(target.clone(), turned);
        std::thread::Builder::new()
            .name("nudge-mirror-audio".into())
            .spawn(move || {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                }
                let mut buffered = VecDeque::new();
                // The device can go away (headphones unplugged): start again on the new default.
                loop {
                    // Closed until there is something to play.
                    while buffered.is_empty() {
                        match from.recv() {
                            Ok(pcm) if wanted() => buffered.extend(pcm),
                            Ok(_) => {} // still on its way when it was turned off
                            Err(_) => return,
                        }
                    }
                    match play(&from, &mut buffered, &target) {
                        Ok(true) => {} // another output: on that one now
                        Ok(false) => break, // the session ended
                        Err(e) => {
                            log::warn!("mirror audio: {e}; trying again");
                            std::thread::sleep(Duration::from_millis(500));
                            if matches!(from.try_recv(), Err(TryRecvError::Disconnected)) {
                                break;
                            }
                        }
                    }
                }
            })
            .expect("couldn't start the audio thread");
        Self { to, turns }
    }

    /// The phone's volume buttons: this PC's volume, one step (as on the
    /// phone: 15 from silent to full) each.
    pub fn turn(&self, steps: i8) {
        let _ = self.turns.send(steps);
    }

    pub fn push(&self, pcm: Vec<u8>) {
        let _ = self.to.send(pcm);
    }
}

fn device_id(d: &IMMDevice) -> Option<String> {
    unsafe {
        let id = d.GetId().ok()?;
        let s = id.to_string().ok();
        CoTaskMemFree(Some(id.0 as *const _));
        s
    }
}

fn form(d: &IMMDevice) -> Option<u32> {
    let v = unsafe { d.OpenPropertyStore(STGM_READ).and_then(|p| p.GetValue(&PKEY_AudioEndpoint_FormFactor)) };
    u32::try_from(&v.ok()?).ok()
}

/// Headphones, or speakers plugged in or paired: Bluetooth or USB, or
/// something in the headphone socket. Not a Bluetooth headset's call sound
/// (a device of its own, telephone quality), nor a screen's speakers.
fn external(d: &IMMDevice) -> bool {
    let bus = unsafe { d.OpenPropertyStore(STGM_READ).and_then(|p| p.GetValue(&PKEY_Device_EnumeratorName)) }
        .map(|v| v.to_string().to_ascii_uppercase())
        .unwrap_or_default();
    match bus.as_str() {
        "BTHHFENUM" => false,
        "BTHENUM" | "BTHLEENUM" | "USB" => true,
        // The PC's own sound chip: whatever is in its socket.
        "HDAUDIO" | "INTELAUDIO" => form(d).is_some_and(|f| f == Headphones.0 as u32 || f == Headset.0 as u32),
        // Other Bluetooth drivers (AMD's) come here: "Headset" is call sound.
        _ => form(d) == Some(Headphones.0 as u32),
    }
}

/// Where the sound goes: Windows' default output, unless that's the built-in
/// speakers while headphones or external speakers are connected: then those.
fn pick(devices: &IMMDeviceEnumerator) -> windows::core::Result<IMMDevice> {
    unsafe {
        let default = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
        // (A screen's speakers chosen in Windows are external too.)
        if external(&default) || form(&default) == Some(DigitalAudioDisplayDevice.0 as u32) {
            return Ok(default);
        }
        let all = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for i in 0..all.GetCount()? {
            let d = all.Item(i)?;
            if external(&d) {
                return Ok(d);
            }
        }
        Ok(default)
    }
}

/// Keeps `target` up to date, and turns its volume; until the speaker is
/// dropped. Not on the playing thread: looking devices up can take longer
/// than its buffer lasts.
fn watch(target: Target, turned: Receiver<i8>) {
    let _ = std::thread::Builder::new().name("nudge-mirror-output".into()).spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let devices: IMMDeviceEnumerator = match unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) } {
            Ok(d) => d,
            Err(e) => {
                log::warn!("mirror audio: can't watch the outputs: {e}");
                return;
            }
        };
        loop {
            match turned.recv_timeout(Duration::from_millis(500)) {
                Ok(first) => {
                    let steps = i32::from(first) + turned.try_iter().map(i32::from).sum::<i32>();
                    if let Err(e) = turn(&devices, steps) {
                        log::warn!("mirror audio: couldn't change the volume: {e}");
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Some(id) = pick(&devices).ok().as_ref().and_then(device_id) {
                        *target.lock().unwrap_or_else(|e| e.into_inner()) = id;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });
}

fn turn(devices: &IMMDeviceEnumerator, steps: i32) -> windows::core::Result<()> {
    unsafe {
        let volume: IAudioEndpointVolume = pick(devices)?.Activate(CLSCTX_ALL, None)?;
        let before = volume.GetMasterVolumeLevelScalar()?;
        let now = (before + steps as f32 / 15.0).clamp(0.0, 1.0);
        volume.SetMasterVolumeLevelScalar(now, std::ptr::null())?;
        if steps > 0 {
            volume.SetMute(false, std::ptr::null())?;
        }
        log::info!("mirror audio: volume {:.0}% -> {:.0}% (the phone's buttons)", before * 100.0, now * 100.0);
        Ok(())
    }
}

/// Plays until the session ends (false) or the sound belongs on another output (true).
fn play(from: &Receiver<Vec<u8>>, buffered: &mut VecDeque<u8>, target: &Target) -> windows::core::Result<bool> {
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = pick(&devices)?;
        let here = device_id(&device).unwrap_or_default();
        *target.lock().unwrap_or_else(|e| e.into_inner()) = here.clone();
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: AUDIO_CHANNELS,
            nSamplesPerSec: AUDIO_RATE,
            nAvgBytesPerSec: AUDIO_RATE * BYTES_PER_FRAME as u32,
            nBlockAlign: BYTES_PER_FRAME as u16,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            200_000, // 20 ms, in 100 ns units
            0,
            &format,
            None,
        )?;
        let ready = CreateEventW(None, false, false, None)?;
        client.SetEventHandle(ready)?;
        let render: IAudioRenderClient = client.GetService()?;
        let size = client.GetBufferSize()?;
        client.Start()?;
        // Which device: Bluetooth headphones may be busy with the phone itself.
        let name = device
            .OpenPropertyStore(STGM_READ)
            .and_then(|p| p.GetValue(&PKEY_Device_FriendlyName))
            .map(|v| v.to_string())
            .unwrap_or_default();
        log::info!("mirror audio: playing on {name} ({} ms device buffer)", size as usize * 1000 / AUDIO_RATE as usize);

        let mut start = if external(&device) { START_EXTERNAL_MS } else { START_MS };
        let mut heard = Instant::now();
        // Opening Bluetooth takes a while: only the newest of what came meanwhile.
        let mut opening = true;
        let mut playing = false;
        let mut stats = (Instant::now(), 0u32, 0u32); // (since, underruns, trims)
        let result = loop {
            WaitForSingleObject(ready, 50);
            // Headphones came or went, or another output was chosen.
            if *target.lock().unwrap_or_else(|e| e.into_inner()) != here {
                log::info!("mirror audio: the output changed");
                break Ok(true);
            }
            loop {
                match from.try_recv() {
                    Ok(pcm) => {
                        heard = Instant::now();
                        buffered.extend(pcm);
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        let _ = client.Stop();
                        let _ = CloseHandle(ready);
                        return Ok(false);
                    }
                }
            }
            if !wanted() || heard.elapsed() >= IDLE {
                log::info!("mirror audio: output closed (no sound from the phone)");
                buffered.clear();
                break Ok(true);
            }
            // Too far behind: drop the oldest.
            let most = if opening { start } else { start + EXTRA_MS };
            if buffered.len() > most * BYTES_PER_MS {
                let excess = buffered.len() - start * BYTES_PER_MS;
                buffered.drain(..excess - excess % BYTES_PER_FRAME);
                stats.2 += u32::from(!opening);
            }
            opening = false;
            if !playing {
                if buffered.len() < start * BYTES_PER_MS {
                    continue;
                }
                playing = true;
            }
            let padding = match client.GetCurrentPadding() {
                Ok(p) => p,
                Err(e) => break Err(e),
            };
            let room = (size - padding) as usize;
            let have = buffered.len() / BYTES_PER_FRAME;
            let n = room.min(have);
            if have == 0 {
                playing = false; // ran dry: buffer up again before carrying on
                stats.1 += 1;
                start = (start + START_MORE_MS).min(START_MOST_MS);
            }
            if n > 0 {
                let out = match render.GetBuffer(n as u32) {
                    Ok(p) => p,
                    Err(e) => break Err(e),
                };
                let out = std::slice::from_raw_parts_mut(out, n * BYTES_PER_FRAME);
                for (o, b) in out.iter_mut().zip(buffered.drain(..n * BYTES_PER_FRAME)) {
                    *o = b;
                }
                if let Err(e) = render.ReleaseBuffer(n as u32, 0) {
                    break Err(e);
                }
            }
            if stats.0.elapsed() >= Duration::from_secs(10) {
                if stats.1 > 0 || stats.2 > 0 {
                    log::info!("mirror audio: ran dry {} times, trimmed {} times in 10 s", stats.1, stats.2);
                }
                stats = (Instant::now(), 0, 0);
            }
        };
        let _ = client.Stop();
        let _ = CloseHandle(ready);
        result
    }
}
