//! Control without the accessibility switch (opt-in, "..." menu): starts
//! Nudge's helper on a phone plugged in with USB debugging allowed for this
//! PC. The helper (the phone's `ShellHelper.kt`) injects real touches, and
//! keeps running with the cable out, until the phone restarts. Then the
//! cable is needed once more: it's checked whenever a mirror window opens.
//!
//! Needs `adb`: next to Nudge, on the PATH, or where Android's tools usually
//! are. Without it nothing happens.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const PKG: &str = "io.github.darrenn19.nudge";

/// Giving up on one adb command (a phone that stopped answering).
const LIMIT: Duration = Duration::from_secs(15);

/// One at a time.
static BUSY: Mutex<()> = Mutex::new(());

fn adb() -> Option<PathBuf> {
    let mut places: Vec<PathBuf> = Vec::new();
    places.extend(std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("adb.exe"))));
    if let Some(path) = std::env::var_os("PATH") {
        // Only full paths: never whatever lies in the current folder.
        places.extend(std::env::split_paths(&path).filter(|p| p.is_absolute()).map(|p| p.join("adb.exe")));
    }
    for (var, rest) in [
        ("ANDROID_HOME", "platform-tools\\adb.exe"),
        ("ANDROID_SDK_ROOT", "platform-tools\\adb.exe"),
        ("LOCALAPPDATA", "Android\\Sdk\\platform-tools\\adb.exe"),
        ("SystemDrive", "\\dev\\android\\platform-tools\\adb.exe"),
    ] {
        if let Some(v) = std::env::var_os(var) {
            let mut p = v;
            if !rest.starts_with('\\') {
                p.push("\\");
            }
            p.push(rest);
            places.push(p.into());
        }
    }
    places.into_iter().find(|p| p.is_file())
}

fn run(adb: &Path, args: &[&str]) -> Option<String> {
    use std::io::Read;
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut child = Command::new(adb)
        .args(args)
        // If this starts adb's server: it needn't look for phones on the
        // Wi-Fi, which takes the mDNS port Nudge finds devices with.
        .env("ADB_MDNS", "0")
        .env("ADB_MDNS_OPENSCREEN", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()?;
    // Read apart: adb's server, if this started it, can hold the pipe open.
    let mut out = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = Vec::new();
        let mut buf = [0u8; 4096];
        while let Ok(n) = out.read(&mut buf) {
            if n == 0 {
                break;
            }
            text.extend_from_slice(&buf[..n]);
            let _ = tx.send(String::from_utf8_lossy(&text).into_owned());
        }
    });
    let until = Instant::now() + LIMIT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                return None;
            }
        }
    }
    let mut said = String::new();
    while let Ok(s) = rx.recv_timeout(Duration::from_millis(100)) {
        said = s;
    }
    Some(said)
}

/// Starts the helper on every plugged-in phone that allows it, unless it
/// runs already. In the background.
pub(super) fn ensure() {
    if !super::settings::get().helper {
        return;
    }
    std::thread::spawn(|| {
        let Ok(_busy) = BUSY.try_lock() else { return };
        let Some(adb) = adb() else {
            log::info!("control helper: no adb on this PC");
            return;
        };
        let Some(list) = run(&adb, &["devices"]) else {
            log::info!("control helper: adb doesn't answer");
            return;
        };
        let phones = ready(&list);
        if phones.is_empty() {
            log::info!("control helper: no phone plugged in with USB debugging allowed");
        }
        for serial in phones {
            match start(&adb, &serial) {
                Ok(what) => log::info!("control helper: {what}"),
                Err(why) => log::warn!("control helper: {why}"),
            }
        }
    });
}

/// The phones in `adb devices` that can be used.
fn ready(list: &str) -> Vec<String> {
    list.lines()
        .filter_map(|l| l.split_once('\t'))
        .filter(|(_, state)| state.trim() == "device")
        .map(|(serial, _)| serial.to_owned())
        .collect()
}

/// The APK's path in `pm path`'s answer, if it's one we'd put in a command.
fn apk(said: &str) -> Option<&str> {
    let path = said.lines().next()?.trim().strip_prefix("package:")?;
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-~=+".contains(c);
    (path.starts_with("/data/app/") && path.chars().all(plain)).then_some(path)
}

fn start(adb: &Path, serial: &str) -> Result<&'static str, String> {
    let shell = |c: &str| run(adb, &["-s", serial, "shell", c]).ok_or("the phone doesn't answer over adb");
    // (The brackets: the search must not find its own command line.)
    let running = format!("pgrep -f '[a]pp_process / {PKG}.ShellHelper' || pgrep -f '^{PKG}.[S]hellHelper'");
    if !shell(&running)?.trim().is_empty() {
        return Ok("already running");
    }
    let said = shell(&format!("pm path {PKG}"))?;
    let Some(apk) = apk(&said) else { return Err("Nudge isn't on that phone".into()) };
    shell(&format!(
        "CLASSPATH={apk} setsid nohup app_process / {PKG}.ShellHelper </dev/null >/dev/null 2>&1 &"
    ))?;
    std::thread::sleep(Duration::from_millis(1500));
    if shell(&running)?.trim().is_empty() {
        return Err("it didn't start (an older Nudge on the phone?)".into());
    }
    Ok("started")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_phones_that_allow_it() {
        let list = "List of devices attached\r\nABC\tdevice\r\nDEF\tunauthorized\r\nGHI\toffline\r\n\r\n";
        assert_eq!(ready(list), ["ABC"]);
    }

    #[test]
    fn only_plain_paths_reach_the_shell() {
        assert_eq!(apk("package:/data/app/~~x-_=/a.b-1==/base.apk\r\n"), Some("/data/app/~~x-_=/a.b-1==/base.apk"));
        assert_eq!(apk("package:/data/app/x;reboot/base.apk"), None);
        assert_eq!(apk(""), None);
    }
}
